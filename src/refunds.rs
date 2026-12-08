//! Refunds.

use serde::{Deserialize, Serialize};

use crate::client::validate_reference;
use crate::{Currency, Money, MoneyError, Paystack, PaystackError};

/// A refund's state at Paystack.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundStatus {
    /// Waiting to be processed.
    Pending,
    /// Being processed.
    Processing,
    /// Sent back to the customer.
    Processed,
    /// Failed. Paystack may need the customer's bank details.
    Failed,
    /// A status this crate doesn't know yet.
    #[serde(untagged)]
    Other(String),
}

/// A refund.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refund {
    /// Paystack's id for the refund.
    pub id: u64,
    /// The amount refunded.
    pub amount: Money,
    /// Its state.
    pub status: RefundStatus,
    /// The reference of the refunded transaction, when Paystack includes it.
    pub transaction_reference: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct RawRefund {
    #[serde(default, deserialize_with = "optional_integer")]
    pub(crate) id: Option<u64>,
    #[serde(deserialize_with = "integer")]
    pub(crate) amount: u64,
    pub(crate) currency: String,
    pub(crate) status: RefundStatus,
    #[serde(default)]
    pub(crate) transaction_reference: Option<String>,
    #[serde(default)]
    transaction: serde_json::Value,
}

/// A whole number that Paystack sends either as a JSON number or as a string: the refund API
/// answers `"id": 19528079`, but refund webhooks carry `"id": "19528079"`.
#[derive(Deserialize)]
#[serde(untagged)]
enum Integer {
    Number(u64),
    Text(String),
}

impl Integer {
    fn value<E: serde::de::Error>(self) -> Result<u64, E> {
        match self {
            Self::Number(number) => Ok(number),
            Self::Text(text) => text.trim().parse().map_err(E::custom),
        }
    }
}

fn integer<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    Integer::deserialize(deserializer)?.value()
}

fn optional_integer<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    Option::<Integer>::deserialize(deserializer)?
        .map(Integer::value)
        .transpose()
}

impl TryFrom<RawRefund> for Refund {
    type Error = PaystackError;

    fn try_from(raw: RawRefund) -> Result<Self, Self::Error> {
        let currency: Currency = raw.currency.parse()?;
        let reference = raw.transaction_reference.or_else(|| {
            raw.transaction
                .get("reference")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });

        Ok(Self {
            id: raw.id.unwrap_or_default(),
            amount: Money::subunit(raw.amount, currency),
            status: raw.status,
            transaction_reference: reference,
        })
    }
}

/// A request to refund a payment.
#[derive(Debug, Clone)]
pub struct CreateRefund {
    reference: String,
    amount: Option<Money>,
    customer_note: Option<String>,
    merchant_note: Option<String>,
}

impl CreateRefund {
    /// Refund the whole of the transaction with this reference.
    #[must_use]
    pub fn full(reference: impl Into<String>) -> Self {
        Self {
            reference: reference.into(),
            amount: None,
            customer_note: None,
            merchant_note: None,
        }
    }

    /// Refund part of the transaction with this reference.
    #[must_use]
    pub fn partial(reference: impl Into<String>, amount: Money) -> Self {
        Self {
            amount: Some(amount),
            ..Self::full(reference)
        }
    }

    /// The reason shown to the customer.
    #[must_use]
    pub fn customer_note(mut self, note: impl Into<String>) -> Self {
        self.customer_note = Some(note.into());
        self
    }

    /// A note for your own records.
    #[must_use]
    pub fn merchant_note(mut self, note: impl Into<String>) -> Self {
        self.merchant_note = Some(note.into());
        self
    }
}

impl Paystack {
    /// Refund a payment, in full or in part.
    ///
    /// The transaction is checked first: it must be paid, and a partial refund must be in the
    /// payment's currency and no more than was paid.
    pub async fn refund(&self, refund: CreateRefund) -> Result<Refund, PaystackError> {
        validate_reference(&refund.reference)?;

        let transaction = self.verify(&refund.reference).await?;
        if !transaction.is_paid() {
            return Err(PaystackError::NotPaid {
                reference: transaction.reference,
                status: transaction.status,
            });
        }

        let amount = refund.amount.unwrap_or(transaction.amount);
        if amount.currency() != transaction.amount.currency() {
            return Err(MoneyError::CurrencyMismatch(amount.currency(), transaction.amount.currency()).into());
        }
        if amount.is_zero() {
            return Err(PaystackError::InvalidAmount(MoneyError::InvalidAmount));
        }
        if amount.subunits() > transaction.amount.subunits() {
            return Err(PaystackError::RefundExceedsPayment {
                requested: amount,
                paid: transaction.amount,
            });
        }

        let mut body = serde_json::json!({
            "transaction": refund.reference,
            "amount": amount.subunits(),
            "currency": amount.currency(),
        });
        if let Some(note) = &refund.customer_note {
            body["customer_note"] = note.as_str().into();
        }
        if let Some(note) = &refund.merchant_note {
            body["merchant_note"] = note.as_str().into();
        }

        let raw: RawRefund = Self::send(self.post("/refund").json(&body)).await?;
        let created: Refund = raw.try_into()?;
        if created.amount != amount {
            return Err(PaystackError::InvalidResponse);
        }

        Ok(created)
    }

    /// Fetch a refund by its id.
    pub async fn fetch_refund(&self, id: u64) -> Result<Refund, PaystackError> {
        let raw: RawRefund = Self::send(self.get("/refund/{id}").url_parameters([("id", id.to_string())])).await?;
        if raw.id != Some(id) {
            return Err(PaystackError::InvalidResponse);
        }

        raw.try_into()
    }
}
