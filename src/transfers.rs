//! Sending money out: recipients, transfers and transfer approval.
//!
//! Transfers move money out of your Paystack balance, so they get extra guards:
//!
//! - They're off until `PAYSTACK_TRANSFERS_ENABLED=true`.
//! - `PAYSTACK_TRANSFER_LIMITS` caps each transfer per currency.
//! - Every transfer needs your own idempotency reference, so a retried request can't pay twice.
//! - Each transfer this app starts is recorded, and the optional approval route tells Paystack to
//!   go ahead only with recorded transfers whose amount and recipient match. A leaked secret key
//!   then can't be used to send money elsewhere through the API.

use laravel::cache;
use laravel::config::Section;
use laravel::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::client::{TRANSFER_CURRENCIES, ensure_currency, validate_code};
use crate::signature::{LEGACY_SIGNATURE_HEADER, SIGNATURE_HEADER};
use crate::{Currency, Money, MoneyError, Paystack, PaystackConfig, PaystackError};

/// How long started transfers are remembered for the approval route.
const LEDGER_TTL_DAYS: i64 = 7;

/// The kind of account a recipient is paid into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum RecipientType {
    /// A Nigerian bank account (NUBAN).
    Nuban,
    /// A Ghanaian bank account.
    Ghipss,
    /// A mobile money wallet (Ghana and Kenya).
    MobileMoney,
    /// A South African bank account.
    Basa,
    /// A Kenyan bank account.
    Kepss,
}

/// A request to create a transfer recipient.
#[derive(Debug, Clone)]
pub struct CreateRecipient {
    kind: RecipientType,
    name: String,
    account_number: String,
    bank_code: String,
    currency: Currency,
    description: Option<String>,
}

impl CreateRecipient {
    /// A recipient paid in `currency` into the account at the bank with `bank_code`.
    #[must_use]
    pub fn new(
        kind: RecipientType,
        name: impl Into<String>,
        account_number: impl Into<String>,
        bank_code: impl Into<String>,
        currency: Currency,
    ) -> Self {
        Self {
            kind,
            name: name.into(),
            account_number: account_number.into(),
            bank_code: bank_code.into(),
            currency,
            description: None,
        }
    }

    /// A note for your own records.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }
}

/// Someone you can send transfers to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipient {
    /// The recipient's `RCP_…` code.
    pub code: String,
    /// The account holder's name.
    pub name: String,
    /// The currency they're paid in.
    pub currency: Currency,
}

#[derive(Deserialize)]
struct RawRecipient {
    recipient_code: String,
    name: String,
    currency: String,
}

/// An account number checked with the bank.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAccount {
    /// The account number.
    pub account_number: String,
    /// The account holder's name, as the bank has it.
    pub account_name: String,
}

/// A request to send money to a recipient.
#[derive(Debug, Clone)]
pub struct InitiateTransfer {
    recipient: String,
    amount: Money,
    reference: String,
    reason: Option<String>,
}

impl InitiateTransfer {
    /// Send `amount` to the recipient (`RCP_…`).
    ///
    /// `reference` is your unique id for this payout, such as `payout-1042`. Paystack refuses a
    /// second transfer with the same reference, so a retry can never pay twice. Use lowercase
    /// letters, digits, `-` and `_`.
    #[must_use]
    pub fn new(recipient_code: impl Into<String>, amount: Money, reference: impl Into<String>) -> Self {
        Self {
            recipient: recipient_code.into(),
            amount,
            reference: reference.into(),
            reason: None,
        }
    }

    /// The narration shown on the recipient's statement.
    #[must_use]
    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

#[derive(Serialize)]
struct TransferBody<'a> {
    source: &'static str,
    amount: u64,
    currency: Currency,
    recipient: &'a str,
    reference: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
}

/// A transfer's state at Paystack.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    /// Waiting for the OTP sent to your business phone. Call [`Paystack::finalize_transfer`].
    Otp,
    /// Accepted and being sent.
    Pending,
    /// Queued behind other transfers.
    Received,
    /// Being processed.
    Processing,
    /// Delivered.
    Success,
    /// Failed. The money stays in your balance.
    Failed,
    /// Sent, then returned by the bank.
    Reversed,
    /// Rejected by your approval route.
    Rejected,
    /// Blocked because your approval route didn't answer in time.
    Blocked,
    /// A status this crate doesn't know yet.
    #[serde(untagged)]
    Other(String),
}

/// A transfer, as Paystack reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    /// Your reference.
    pub reference: String,
    /// Paystack's `TRF_…` code.
    pub code: String,
    /// The amount sent.
    pub amount: Money,
    /// Its state.
    pub status: TransferStatus,
    /// The recipient's `RCP_…` code, when Paystack includes it.
    pub recipient_code: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct RawTransfer {
    pub(crate) reference: String,
    transfer_code: String,
    pub(crate) amount: u64,
    pub(crate) currency: String,
    status: TransferStatus,
    #[serde(default)]
    recipient: Value,
}

impl TryFrom<RawTransfer> for Transfer {
    type Error = PaystackError;

    fn try_from(raw: RawTransfer) -> Result<Self, Self::Error> {
        Ok(Self {
            reference: raw.reference,
            code: raw.transfer_code,
            amount: Money::subunit(raw.amount, raw.currency.parse()?),
            status: raw.status,
            recipient_code: recipient_code(&raw.recipient),
        })
    }
}

/// Paystack sends the recipient as a code or as an object, depending on the endpoint.
fn recipient_code(value: &Value) -> Option<String> {
    match value {
        Value::String(code) => Some(code.clone()),
        Value::Object(object) => object.get("recipient_code").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    }
}

/// What the ledger remembers about a transfer this app started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LedgerEntry {
    amount: u64,
    currency: Currency,
    recipient: String,
}

fn ledger_key(reference: &str) -> String {
    format!(
        "paystack:transfer:{}",
        hex::encode(Sha256::digest(reference.as_bytes()))
    )
}

/// Check a transfer reference: 16 to 50 lowercase letters, digits, `-` or `_`... in practice
/// Paystack accepts shorter ones, so only the characters and an upper bound are enforced.
fn validate_transfer_reference(reference: &str) -> Result<(), PaystackError> {
    let valid = !reference.is_empty()
        && reference.len() <= 100
        && reference
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_'));

    if valid {
        Ok(())
    } else {
        Err(PaystackError::InvalidReference)
    }
}

impl PaystackConfig {
    /// Parse `PAYSTACK_TRANSFER_LIMITS` into amounts.
    pub fn transfer_limits(&self) -> Result<Vec<Money>, MoneyError> {
        parse_limits(&self.transfer_limits)
    }
}

fn parse_limits(limits: &[String]) -> Result<Vec<Money>, MoneyError> {
    limits.iter().map(|limit| limit.trim().parse()).collect()
}

impl Paystack {
    /// Check that a transfer of `amount` would be allowed, without calling Paystack.
    ///
    /// Fails with [`PaystackError::UnsupportedCurrency`] or [`PaystackError::InvalidAmount`] for
    /// an amount Paystack can't transfer, with [`PaystackError::TransfersDisabled`] unless
    /// `PAYSTACK_TRANSFERS_ENABLED=true`, and with [`PaystackError::TransferLimitExceeded`] above
    /// `PAYSTACK_TRANSFER_LIMITS`.
    ///
    /// [`Paystack::transfer`] runs the same check. Call it yourself first, before
    /// [`Paystack::resolve_account`] and [`Paystack::create_recipient`], so a payout that would be
    /// refused never reaches Paystack. In test mode, Paystack allows only a few account lookups a
    /// day.
    pub fn check_transfer(&self, amount: Money) -> Result<(), PaystackError> {
        ensure_currency(amount.currency(), TRANSFER_CURRENCIES, "a transfer")?;
        if amount.is_zero() {
            return Err(PaystackError::InvalidAmount(MoneyError::InvalidAmount));
        }
        if !self.transfers_enabled {
            return Err(PaystackError::TransfersDisabled);
        }

        let limits = parse_limits(&self.transfer_limits)?;
        if limits.is_empty() {
            return Ok(());
        }

        match limits.iter().find(|limit| limit.currency() == amount.currency()) {
            Some(limit) if amount.subunits() <= limit.subunits() => Ok(()),
            Some(limit) => Err(PaystackError::TransferLimitExceeded { amount, limit: *limit }),
            None => Err(PaystackError::TransferLimitExceeded {
                amount,
                limit: Money::subunit(0, amount.currency()),
            }),
        }
    }
}

impl Paystack {
    /// Look up the name on a bank account before paying it.
    ///
    /// Show the name to whoever is setting up the payout so a mistyped account number is caught
    /// before any money moves.
    pub async fn resolve_account(
        &self,
        account_number: &str,
        bank_code: &str,
    ) -> Result<ResolvedAccount, PaystackError> {
        validate_account(account_number, bank_code)?;

        Self::send(
            self.get("/bank/resolve")
                .query([("account_number", account_number), ("bank_code", bank_code)]),
        )
        .await
    }

    /// Create a transfer recipient.
    pub async fn create_recipient(&self, recipient: CreateRecipient) -> Result<Recipient, PaystackError> {
        validate_account(&recipient.account_number, &recipient.bank_code)?;
        ensure_currency(recipient.currency, TRANSFER_CURRENCIES, "a transfer")?;
        if recipient.name.trim().is_empty() {
            return Err(PaystackError::InvalidResponse);
        }

        let mut body = serde_json::json!({
            "type": recipient.kind,
            "name": recipient.name.trim(),
            "account_number": recipient.account_number,
            "bank_code": recipient.bank_code,
            "currency": recipient.currency,
        });
        if let Some(description) = &recipient.description {
            body["description"] = description.as_str().into();
        }

        let raw: RawRecipient = Self::send(self.post("/transferrecipient").json(&body)).await?;
        Ok(Recipient {
            code: raw.recipient_code,
            name: raw.name,
            currency: raw.currency.parse()?,
        })
    }

    /// Send money to a recipient.
    ///
    /// Fails as [`Paystack::check_transfer`] does before anything is sent: unless
    /// `PAYSTACK_TRANSFERS_ENABLED=true`, above `PAYSTACK_TRANSFER_LIMITS`, or for an amount
    /// Paystack can't transfer.
    ///
    /// When OTPs are on for your business, the transfer comes back as
    /// [`TransferStatus::Otp`]: confirm it with [`Paystack::finalize_transfer`].
    pub async fn transfer(&self, transfer: InitiateTransfer) -> Result<Transfer, PaystackError> {
        validate_code(&transfer.recipient, "RCP_")?;
        validate_transfer_reference(&transfer.reference)?;
        self.check_transfer(transfer.amount)?;

        // Record the transfer first: Paystack calls the approval route while this request is
        // still in flight.
        let entry = LedgerEntry {
            amount: transfer.amount.subunits(),
            currency: transfer.amount.currency(),
            recipient: transfer.recipient.clone(),
        };
        let key = ledger_key(&transfer.reference);
        if !cache::add(&key, &entry, LEDGER_TTL_DAYS.days())
            .await
            .map_err(|_| PaystackError::Unavailable)?
        {
            // A transfer with this reference was already started: let Paystack's own idempotency
            // answer, but only if it's the same transfer.
            let existing: Option<LedgerEntry> = cache::get(&key).await.map_err(|_| PaystackError::Unavailable)?;
            if existing.as_ref() != Some(&entry) {
                return Err(PaystackError::InvalidReference);
            }
        }

        let body = TransferBody {
            source: "balance",
            amount: transfer.amount.subunits(),
            currency: transfer.amount.currency(),
            recipient: &transfer.recipient,
            reference: &transfer.reference,
            reason: transfer.reason.as_deref(),
        };

        let raw: RawTransfer = Self::send(self.post("/transfer").json(&body)).await?;
        if raw.reference != transfer.reference {
            return Err(PaystackError::InvalidResponse);
        }

        raw.try_into()
    }

    /// Confirm a transfer with the OTP sent to your business phone.
    pub async fn finalize_transfer(&self, transfer_code: &str, otp: &str) -> Result<Transfer, PaystackError> {
        validate_code(transfer_code, "TRF_")?;
        if otp.is_empty() || otp.len() > 10 || !otp.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(PaystackError::InvalidReference);
        }

        let body = serde_json::json!({ "transfer_code": transfer_code, "otp": otp });
        let raw: RawTransfer = Self::send(self.post("/transfer/finalize_transfer").json(&body)).await?;

        raw.try_into()
    }

    /// Look a transfer up by your reference.
    pub async fn verify_transfer(&self, reference: &str) -> Result<Transfer, PaystackError> {
        validate_transfer_reference(reference)?;

        let raw: RawTransfer = Self::send(
            self.get("/transfer/verify/{reference}")
                .url_parameters([("reference", reference)]),
        )
        .await?;
        if raw.reference != reference {
            return Err(PaystackError::InvalidResponse);
        }

        raw.try_into()
    }
}

fn validate_account(account_number: &str, bank_code: &str) -> Result<(), PaystackError> {
    let digits = |text: &str, max: usize| {
        !text.is_empty() && text.len() <= max && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
    };

    if digits(account_number, 34) && digits(bank_code, 20) {
        Ok(())
    } else {
        Err(PaystackError::InvalidReference)
    }
}

/// One transfer in an approval request.
#[derive(Deserialize)]
struct ApprovalItem {
    reference: String,
    amount: u64,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    recipient: Value,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ApprovalRequest {
    Bulk { transfers: Vec<ApprovalItem> },
    Single(ApprovalItem),
}

/// `POST /api/paystack/transfer-approval`: approve transfers this app started.
///
/// Registered when `PAYSTACK_TRANSFER_APPROVAL=true`. Set the URL as your transfer approval URL
/// in the Paystack dashboard. Paystack calls it before sending each transfer, and the route
/// answers `200` only when every transfer in the request was recorded by
/// [`Paystack::transfer`] with the same amount, currency and recipient. Anything else gets
/// `400`, which makes Paystack reject the transfer.
pub async fn transfer_approval(config: Section<PaystackConfig>, request: Request) -> laravel::Result<Response> {
    let reject = || Ok(StatusCode::BAD_REQUEST.into_response());

    let Some(body) = request.content() else {
        return reject();
    };
    if body.len() > config.webhook_max_bytes {
        return reject();
    }

    // Paystack doesn't document signing approval requests, so a signature is checked when one is
    // sent, and the decision never depends on it: only transfers this app recorded are approved.
    if (request.header(SIGNATURE_HEADER).is_some() || request.header(LEGACY_SIGNATURE_HEADER).is_some())
        && crate::webhook::check_signature(&config, &request, body).is_err()
    {
        tracing::warn!("Rejected a Paystack transfer approval request with a bad signature");
        return reject();
    }

    let items = match serde_json::from_slice::<ApprovalRequest>(body) {
        Ok(ApprovalRequest::Bulk { transfers }) if !transfers.is_empty() && transfers.len() <= 100 => transfers,
        Ok(ApprovalRequest::Single(item)) => vec![item],
        _ => {
            tracing::warn!("Rejected a Paystack transfer approval request that couldn't be read");
            return reject();
        }
    };

    for item in &items {
        if !approved(item).await? {
            tracing::warn!(
                reference_hash = %&ledger_key(&item.reference)[18..30],
                "Rejected a Paystack transfer this application didn't start, or that doesn't match"
            );
            return reject();
        }
    }

    Ok(StatusCode::OK.into_response())
}

async fn approved(item: &ApprovalItem) -> laravel::Result<bool> {
    let Some(entry) = cache::get::<LedgerEntry>(&ledger_key(&item.reference)).await? else {
        return Ok(false);
    };

    let currency_matches = match &item.currency {
        Some(currency) => currency.parse::<Currency>().ok() == Some(entry.currency),
        None => true,
    };
    let recipient_matches = match recipient_code(&item.recipient) {
        Some(code) => code == entry.recipient,
        None => true,
    };

    Ok(item.amount == entry.amount && currency_matches && recipient_matches)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_references_are_lowercase_and_safe() {
        assert!(validate_transfer_reference("payout-1042_a").is_ok());
        for bad in ["", "Payout", "pay out", "../x", "a/b", &"a".repeat(101)] {
            assert!(validate_transfer_reference(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn recipients_are_read_from_codes_or_objects() {
        assert_eq!(recipient_code(&"RCP_1".into()), Some("RCP_1".into()));
        assert_eq!(
            recipient_code(&serde_json::json!({ "recipient_code": "RCP_2" })),
            Some("RCP_2".into())
        );
        assert_eq!(recipient_code(&serde_json::json!(12)), None);
    }

    #[test]
    fn ledger_keys_dont_contain_the_reference() {
        assert!(!ledger_key("payout-1042").contains("payout"));
    }
}
