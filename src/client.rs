//! Calling Paystack's transaction API.

use laravel::errors::Status;
use laravel::http::client::{self, PendingRequest};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Currency, Money, MoneyError, PaystackConfig, Secret};

/// Paystack's API host. It isn't configurable, so the secret key can only ever be sent here.
pub const API_BASE_URL: &str = "https://api.paystack.co";

/// Currencies Paystack accepts for plans and subscriptions.
pub(crate) const PLAN_CURRENCIES: &[Currency] = &[Currency::Ngn, Currency::Ghs, Currency::Zar, Currency::Usd];

/// Currencies Paystack accepts for split payments.
pub(crate) const SPLIT_CURRENCIES: &[Currency] = &[Currency::Ngn, Currency::Ghs, Currency::Zar, Currency::Usd];

/// Currencies Paystack can send transfers in.
pub(crate) const TRANSFER_CURRENCIES: &[Currency] = &[Currency::Ngn, Currency::Ghs, Currency::Kes, Currency::Zar];

/// The longest transaction reference accepted.
const MAX_REFERENCE_LEN: usize = 100;

/// What went wrong talking to Paystack or checking a payment.
#[derive(Debug, thiserror::Error, Status)]
#[non_exhaustive]
pub enum PaystackError {
    /// Paystack couldn't be reached, or took too long.
    #[error("Paystack couldn't be reached")]
    #[status(503)]
    Unavailable,

    /// Paystack answered with an error.
    #[error("Paystack returned {status}: {message}")]
    #[status(502)]
    Api {
        /// The HTTP status Paystack returned.
        status: u16,
        /// Paystack's message, which never contains your keys.
        message: String,
    },

    /// Paystack's answer didn't have the expected shape.
    #[error("Paystack's response couldn't be read")]
    #[status(502)]
    InvalidResponse,

    /// The transaction reference contains characters Paystack doesn't allow.
    #[error("the transaction reference is invalid")]
    #[status(422)]
    InvalidReference,

    /// The email address is empty or obviously invalid.
    #[error("the customer's email address is invalid")]
    #[status(422)]
    InvalidEmail,

    /// A Paystack code didn't have the expected shape, such as `PLN_` followed by letters and digits.
    #[error("the code must start with {expected} followed by letters and digits")]
    #[status(422)]
    InvalidCode {
        /// The prefix that was expected.
        expected: &'static str,
    },

    /// Paystack doesn't accept this currency for this operation.
    #[error("{operation} isn't available in {currency}")]
    #[status(422)]
    UnsupportedCurrency {
        /// The currency given.
        currency: Currency,
        /// What was attempted.
        operation: &'static str,
    },

    /// A refund asked for more than the customer paid.
    #[error("the refund of {requested} is more than the {paid} paid")]
    #[status(422)]
    RefundExceedsPayment {
        /// The refund asked for.
        requested: Money,
        /// What the customer paid.
        paid: Money,
    },

    /// Transfers are switched off. Set `PAYSTACK_TRANSFERS_ENABLED=true` to send money out.
    #[error("transfers are disabled")]
    #[status(403)]
    TransfersDisabled,

    /// A transfer is above the limit set in `PAYSTACK_TRANSFER_LIMITS`.
    #[error("the transfer of {amount} is above the {limit} limit")]
    #[status(422)]
    TransferLimitExceeded {
        /// The transfer's amount.
        amount: Money,
        /// The configured limit, or zero when the currency has no limit and limits are set.
        limit: Money,
    },

    /// The amount is zero, or uses a currency this crate doesn't support.
    #[error("the amount is invalid: {0}")]
    #[status(422)]
    InvalidAmount(#[from] MoneyError),

    /// The transaction exists but wasn't paid.
    #[error("the transaction {reference} isn't paid (status: {status})")]
    #[status(402)]
    NotPaid {
        /// The transaction reference.
        reference: String,
        /// Paystack's status for it.
        status: TransactionStatus,
    },

    /// The transaction was paid, but not the expected amount or currency.
    #[error("the transaction {reference} paid {paid}, but {expected} was expected")]
    #[status(402)]
    AmountMismatch {
        /// The transaction reference.
        reference: String,
        /// What was expected.
        expected: Money,
        /// What Paystack says was paid.
        paid: Money,
    },
}

/// A request to start a transaction.
///
/// ```
/// use laravel_paystack::{Currency, InitializeTransaction, Money};
///
/// let request = InitializeTransaction::new("ada@example.com", Money::major(5_000, Currency::Ngn).unwrap())
///     .reference("order-1042")
///     .callback_url("https://shop.example.com/paystack/callback");
/// ```
#[derive(Debug, Clone)]
pub struct InitializeTransaction {
    email: String,
    amount: Money,
    reference: Option<String>,
    callback_url: Option<String>,
    channels: Vec<String>,
    metadata: Option<Value>,
    plan: Option<String>,
    split: Option<Split>,
}

/// How a payment is shared with subaccounts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Split {
    /// A saved split, by its `SPL_…` code.
    Code(String),
    /// Send the payment to one subaccount (`ACCT_…`).
    Subaccount {
        /// The subaccount's code.
        code: String,
        /// A flat fee you keep, overriding the subaccount's percentage.
        transaction_charge: Option<Money>,
        /// Who pays Paystack's fee.
        bearer: Bearer,
    },
}

/// Who pays Paystack's fee on a payment sent to a subaccount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bearer {
    /// Your main account pays the fee.
    #[default]
    Account,
    /// The subaccount pays the fee.
    Subaccount,
}

impl InitializeTransaction {
    /// Charge `amount` to the customer with this email address.
    #[must_use]
    pub fn new(email: impl Into<String>, amount: Money) -> Self {
        Self {
            email: email.into(),
            amount,
            reference: None,
            callback_url: None,
            channels: Vec::new(),
            metadata: None,
            plan: None,
            split: None,
        }
    }

    /// Subscribe the customer to a plan (`PLN_…`) when they pay. Paystack charges the plan's
    /// amount, so give the plan's price as the amount.
    #[must_use]
    pub fn plan(mut self, plan_code: impl Into<String>) -> Self {
        self.plan = Some(plan_code.into());
        self
    }

    /// Share the payment using a saved split (`SPL_…`).
    #[must_use]
    pub fn split_code(mut self, split_code: impl Into<String>) -> Self {
        self.split = Some(Split::Code(split_code.into()));
        self
    }

    /// Send the payment to a subaccount (`ACCT_…`), keeping `transaction_charge` if given.
    #[must_use]
    pub fn subaccount(mut self, code: impl Into<String>, transaction_charge: Option<Money>, bearer: Bearer) -> Self {
        self.split = Some(Split::Subaccount {
            code: code.into(),
            transaction_charge,
            bearer,
        });
        self
    }

    /// Your own unique reference. Paystack generates one when it isn't set.
    #[must_use]
    pub fn reference(mut self, reference: impl Into<String>) -> Self {
        self.reference = Some(reference.into());
        self
    }

    /// Where Paystack sends the customer after checkout. Never treat a visit to this URL as proof
    /// of payment: verify the reference first.
    #[must_use]
    pub fn callback_url(mut self, url: impl Into<String>) -> Self {
        self.callback_url = Some(url.into());
        self
    }

    /// Limit checkout to these channels, such as `card`, `bank`, `ussd` or `bank_transfer`.
    #[must_use]
    pub fn channels<I, S>(mut self, channels: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.channels = channels.into_iter().map(Into::into).collect();
        self
    }

    /// Extra data stored with the transaction and sent back in webhooks.
    #[must_use]
    pub fn metadata(mut self, metadata: Value) -> Self {
        self.metadata = Some(metadata);
        self
    }

    fn validate(&self) -> Result<(), PaystackError> {
        validate_email(&self.email)?;
        if self.amount.is_zero() {
            return Err(PaystackError::InvalidAmount(MoneyError::InvalidAmount));
        }
        if let Some(reference) = &self.reference {
            validate_reference(reference)?;
        }
        if let Some(plan) = &self.plan {
            validate_code(plan, "PLN_")?;
            ensure_currency(self.amount.currency(), PLAN_CURRENCIES, "a subscription")?;
        }
        if self.split.is_some() {
            ensure_currency(self.amount.currency(), SPLIT_CURRENCIES, "a split payment")?;
        }
        match &self.split {
            Some(Split::Code(code)) => validate_code(code, "SPL_")?,
            Some(Split::Subaccount {
                code,
                transaction_charge,
                ..
            }) => {
                validate_code(code, "ACCT_")?;
                if let Some(charge) = transaction_charge {
                    if charge.currency() != self.amount.currency() {
                        return Err(MoneyError::CurrencyMismatch(charge.currency(), self.amount.currency()).into());
                    }
                    if charge.subunits() > self.amount.subunits() {
                        return Err(PaystackError::InvalidAmount(MoneyError::InvalidAmount));
                    }
                }
            }
            None => {}
        }

        Ok(())
    }
}

#[derive(Serialize)]
struct InitializeBody<'a> {
    email: &'a str,
    amount: String,
    currency: Currency,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    callback_url: Option<&'a str>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    channels: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    split_code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subaccount: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transaction_charge: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bearer: Option<Bearer>,
}

/// A started transaction: send the customer to `authorization_url`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitializedTransaction {
    /// The checkout page to redirect the customer to.
    pub authorization_url: String,
    /// The code for Paystack's inline popup.
    pub access_code: String,
    /// The transaction reference.
    pub reference: String,
}

/// A transaction's state at Paystack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransactionStatus {
    /// Paid.
    Success,
    /// The charge failed.
    Failed,
    /// The customer left checkout.
    Abandoned,
    /// The charge is in progress.
    Ongoing,
    /// Waiting on the customer or bank.
    Pending,
    /// Being processed.
    Processing,
    /// Queued for processing.
    Queued,
    /// The payment was reversed.
    Reversed,
    /// A status this crate doesn't know yet.
    #[serde(untagged)]
    Other(String),
}

impl std::fmt::Display for TransactionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Abandoned => "abandoned",
            Self::Ongoing => "ongoing",
            Self::Pending => "pending",
            Self::Processing => "processing",
            Self::Queued => "queued",
            Self::Reversed => "reversed",
            Self::Other(other) => other,
        };
        f.write_str(text)
    }
}

/// A transaction as Paystack's verify endpoint reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transaction {
    /// Paystack's id for the transaction.
    pub id: u64,
    /// The transaction reference.
    pub reference: String,
    /// The transaction's state.
    pub status: TransactionStatus,
    /// The amount charged.
    pub amount: Money,
    /// When it was paid, as Paystack's ISO 8601 text.
    pub paid_at: Option<String>,
    /// The channel used, such as `card`.
    pub channel: Option<String>,
    /// The customer's email address.
    pub customer_email: Option<String>,
    /// The metadata given when the transaction started.
    pub metadata: Value,
}

impl Transaction {
    /// Whether Paystack reports the transaction as paid.
    #[must_use]
    pub fn is_paid(&self) -> bool {
        self.status == TransactionStatus::Success
    }

    /// Succeed only if the transaction was paid, in full, in the expected currency.
    ///
    /// Call this with the amount your order expects, taken from your own database, never from
    /// the request.
    pub fn ensure_paid(&self, expected: Money) -> Result<(), PaystackError> {
        if !self.is_paid() {
            return Err(PaystackError::NotPaid {
                reference: self.reference.clone(),
                status: self.status.clone(),
            });
        }
        if self.amount != expected {
            return Err(PaystackError::AmountMismatch {
                reference: self.reference.clone(),
                expected,
                paid: self.amount,
            });
        }

        Ok(())
    }
}

/// The transaction fields Paystack sends, before they're checked and typed.
#[derive(Deserialize)]
pub(crate) struct RawTransaction {
    pub(crate) id: u64,
    pub(crate) reference: String,
    pub(crate) status: TransactionStatus,
    pub(crate) amount: u64,
    pub(crate) currency: String,
    #[serde(default)]
    paid_at: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    customer: Option<RawCustomer>,
    #[serde(default)]
    metadata: Value,
}

#[derive(Deserialize)]
struct RawCustomer {
    email: Option<String>,
}

impl TryFrom<RawTransaction> for Transaction {
    type Error = PaystackError;

    fn try_from(raw: RawTransaction) -> Result<Self, Self::Error> {
        let currency: Currency = raw.currency.parse()?;

        Ok(Self {
            id: raw.id,
            reference: raw.reference,
            status: raw.status,
            amount: Money::subunit(raw.amount, currency),
            paid_at: raw.paid_at,
            channel: raw.channel,
            customer_email: raw.customer.and_then(|customer| customer.email),
            // Paystack sends an empty string when there's no metadata.
            metadata: match raw.metadata {
                Value::String(text) if text.is_empty() => Value::Null,
                other => other,
            },
        })
    }
}

#[derive(Deserialize)]
struct Envelope<T> {
    status: bool,
    #[serde(default)]
    message: String,
    data: Option<T>,
}

/// A client for Paystack's API. Resolve it with `Inject<Paystack>`.
#[derive(Clone)]
pub struct Paystack {
    secret_key: Secret,
    timeout: laravel::time::ExactDuration,
    pub(crate) transfers_enabled: bool,
    pub(crate) transfer_limits: Vec<String>,
}

impl std::fmt::Debug for Paystack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Paystack")
            .field("secret_key", &self.secret_key)
            .finish_non_exhaustive()
    }
}

impl Paystack {
    /// A client using the given configuration.
    #[must_use]
    pub fn new(config: &PaystackConfig) -> Self {
        Self {
            secret_key: config.secret_key.clone(),
            timeout: config.timeout,
            transfers_enabled: config.transfers_enabled,
            transfer_limits: config.transfer_limits.clone(),
        }
    }

    fn request(&self) -> PendingRequest {
        client::base_url(API_BASE_URL)
            .token(self.secret_key.expose())
            .accept_json()
            .timeout(self.timeout)
    }

    /// A `GET` request to a path on Paystack's API.
    pub(crate) fn get(&self, path: &str) -> PendingRequest {
        self.request().get(path)
    }

    /// A `POST` request to a path on Paystack's API.
    pub(crate) fn post(&self, path: &str) -> PendingRequest {
        self.request().post(path)
    }

    /// Send a request and return its `data`.
    pub(crate) async fn send<T: serde::de::DeserializeOwned>(request: PendingRequest) -> Result<T, PaystackError> {
        unwrap(request.await)
    }

    /// Send a request whose response has no `data`, only a status and message.
    pub(crate) async fn send_ack(request: PendingRequest) -> Result<(), PaystackError> {
        let response = match request.await {
            Ok(response) => response,
            Err(client::Error::Connection(_)) => return Err(PaystackError::Unavailable),
            Err(_) => return Err(PaystackError::InvalidResponse),
        };
        let status = response.status().as_u16();

        match response.json::<Envelope<Value>>() {
            Ok(Envelope { status: true, .. }) if response.successful() => Ok(()),
            Ok(Envelope { message, .. }) => Err(PaystackError::Api {
                status,
                message: truncate(&message),
            }),
            Err(_) => Err(PaystackError::Api {
                status,
                message: String::new(),
            }),
        }
    }

    /// Start a transaction and get the checkout URL for the customer.
    pub async fn initialize(
        &self,
        transaction: InitializeTransaction,
    ) -> Result<InitializedTransaction, PaystackError> {
        transaction.validate()?;

        let body = InitializeBody {
            email: transaction.email.trim(),
            amount: transaction.amount.subunits().to_string(),
            currency: transaction.amount.currency(),
            reference: transaction.reference.as_deref(),
            callback_url: transaction.callback_url.as_deref(),
            channels: &transaction.channels,
            metadata: transaction.metadata.as_ref(),
            plan: transaction.plan.as_deref(),
            split_code: match &transaction.split {
                Some(Split::Code(code)) => Some(code),
                _ => None,
            },
            subaccount: match &transaction.split {
                Some(Split::Subaccount { code, .. }) => Some(code),
                _ => None,
            },
            transaction_charge: match &transaction.split {
                Some(Split::Subaccount {
                    transaction_charge: Some(charge),
                    ..
                }) => Some(charge.subunits()),
                _ => None,
            },
            bearer: match &transaction.split {
                Some(Split::Subaccount { bearer, .. }) => Some(*bearer),
                _ => None,
            },
        };

        let started: InitializedTransaction = Self::send(self.post("/transaction/initialize").json(&body)).await?;
        if let Some(reference) = &transaction.reference
            && reference != &started.reference
        {
            return Err(PaystackError::InvalidResponse);
        }
        // Customers are redirected here, so it must be Paystack's own checkout.
        if !crate::subscriptions::is_paystack_url(&started.authorization_url) {
            return Err(PaystackError::InvalidResponse);
        }

        Ok(started)
    }

    /// Look a transaction up by reference.
    ///
    /// This only reports what Paystack knows. To check that an order was paid, use
    /// [`Paystack::verify_payment`] with the amount the order expects.
    pub async fn verify(&self, reference: &str) -> Result<Transaction, PaystackError> {
        validate_reference(reference)?;

        let raw: RawTransaction = Self::send(
            self.get("/transaction/verify/{reference}")
                .url_parameters([("reference", reference)]),
        )
        .await?;
        if raw.reference != reference {
            return Err(PaystackError::InvalidResponse);
        }

        raw.try_into()
    }

    /// Verify that the transaction was paid in full, in the expected currency.
    ///
    /// Run this on your server before fulfilling an order. The redirect back from checkout, and
    /// anything else the browser sends, can be forged.
    pub async fn verify_payment(&self, reference: &str, expected: Money) -> Result<Transaction, PaystackError> {
        let transaction = self.verify(reference).await?;
        transaction.ensure_paid(expected)?;

        Ok(transaction)
    }
}

fn unwrap<T: serde::de::DeserializeOwned>(
    response: Result<client::Response, client::Error>,
) -> Result<T, PaystackError> {
    let response = match response {
        Ok(response) => response,
        Err(client::Error::Connection(_)) => return Err(PaystackError::Unavailable),
        Err(_) => return Err(PaystackError::InvalidResponse),
    };

    let status = response.status().as_u16();

    match response.json::<Envelope<T>>() {
        Ok(Envelope {
            status: true,
            data: Some(data),
            ..
        }) if response.successful() => Ok(data),
        Ok(Envelope { message, .. }) => Err(PaystackError::Api {
            status,
            message: truncate(&message),
        }),
        Err(_) if response.successful() => Err(PaystackError::InvalidResponse),
        Err(_) => Err(PaystackError::Api {
            status,
            message: String::new(),
        }),
    }
}

fn truncate(message: &str) -> String {
    message.chars().take(200).collect()
}

/// Reject empty or obviously invalid email addresses before they reach Paystack.
pub(crate) fn validate_email(email: &str) -> Result<(), PaystackError> {
    let email = email.trim();
    let valid = email.len() <= 254
        && !email.chars().any(char::is_whitespace)
        && email
            .split_once('@')
            .is_some_and(|(user, domain)| !user.is_empty() && domain.contains('.') && !domain.starts_with('.'));

    if valid {
        Ok(())
    } else {
        Err(PaystackError::InvalidEmail)
    }
}

/// Check a Paystack object code, such as `PLN_abc123`, before it's put in a URL or request.
///
/// Codes start with a known prefix followed by letters and digits, so a code meant for one kind
/// of object can't be passed where another is expected, and no code can change the request path.
pub(crate) fn validate_code(code: &str, prefix: &'static str) -> Result<(), PaystackError> {
    let valid = code.len() <= 64
        && code
            .strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_alphanumeric()));

    if valid {
        Ok(())
    } else {
        Err(PaystackError::InvalidCode { expected: prefix })
    }
}

/// Fail unless `currency` is one Paystack accepts for `operation`.
pub(crate) fn ensure_currency(
    currency: Currency,
    allowed: &[Currency],
    operation: &'static str,
) -> Result<(), PaystackError> {
    if allowed.contains(&currency) {
        Ok(())
    } else {
        Err(PaystackError::UnsupportedCurrency { currency, operation })
    }
}

/// Check a reference against the characters Paystack allows: letters, digits, `-`, `.` and `=`.
pub(crate) fn validate_reference(reference: &str) -> Result<(), PaystackError> {
    let valid = !reference.is_empty()
        && reference.len() <= MAX_REFERENCE_LEN
        && reference
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'=' | b'_'));

    if valid {
        Ok(())
    } else {
        Err(PaystackError::InvalidReference)
    }
}
