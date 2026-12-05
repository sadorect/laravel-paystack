//! The webhook route, and the events it dispatches.

use std::net::IpAddr;

use laravel::cache;
use laravel::config::Section;
use laravel::event::Event;
use laravel::prelude::*;
use laravel::queue::Queueable;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::client::{RawTransaction, validate_code};
use crate::refunds::RawRefund;
use crate::signature::{self, LEGACY_SIGNATURE_HEADER, SIGNATURE_HEADER, SignatureError};
use crate::{
    Money, Paystack, PaystackConfig, PaystackError, Refund, SubscriptionStatus, Transaction, Transfer, TransferStatus,
};

/// A verified webhook from Paystack, dispatched once per event.
///
/// Every webhook that passes the signature check and hasn't been seen before dispatches this
/// event, whatever its type. Listen for it to handle events this crate doesn't type yet, such as
/// `transfer.success` or `refund.processed`.
#[derive(Debug, Clone, Event, Queueable)]
pub struct WebhookReceived {
    /// The event name, such as `charge.success`.
    pub event: String,
    /// The event's `data` object, as Paystack sent it.
    pub data: Value,
    /// The id of the signing key that matched, or `None` for a legacy signature.
    pub key_id: Option<String>,
}

/// A `charge.success` webhook for a payment.
///
/// When `PAYSTACK_VERIFY_CHARGES` is on (the default), the transaction has been confirmed with
/// Paystack's verify endpoint, and its amount, currency and status match the webhook.
///
/// It doesn't know what your order should cost, so a listener must still compare the amount
/// with the order's own price before fulfilling it, with [`Transaction::ensure_paid`]:
///
/// ```ignore
/// #[listener(queued)]
/// pub async fn fulfil_order(event: Event<ChargeSucceeded>) -> laravel::Result<()> {
///     let order = Order::find_by_reference(&event.transaction.reference).await?;
///     event.transaction.ensure_paid(order.total())?;
///     order.mark_paid().await
/// }
/// ```
#[derive(Debug, Clone, Event, Queueable)]
pub struct ChargeSucceeded {
    /// The paid transaction.
    pub transaction: Transaction,
    /// Whether the transaction was confirmed with Paystack's API.
    pub verified: bool,
}

/// A subscription was created, renewed, cancelled or failed to charge.
///
/// Dispatched for `subscription.*`, `invoice.*` and renewal `charge.success` webhooks, with the
/// subscription's current state fetched from Paystack's API. With the `billable` feature, the
/// stored subscription is updated before this is dispatched.
#[derive(Debug, Clone, Event, Queueable)]
pub struct SubscriptionChanged {
    /// The webhook that caused it, such as `subscription.disable`.
    pub event: String,
    /// The subscription's `SUB_…` code.
    pub code: String,
    /// Its current state.
    pub status: SubscriptionStatus,
    /// The amount charged each period.
    pub amount: Money,
    /// The plan's `PLN_…` code.
    pub plan_code: String,
    /// The customer's `CUS_…` code.
    pub customer_code: String,
    /// When the next charge is due, as Paystack's ISO 8601 text.
    pub next_payment_date: Option<String>,
}

/// A transfer succeeded, failed or was reversed.
///
/// Dispatched only after the transfer is confirmed with Paystack's verify endpoint, with a
/// matching status and amount.
#[derive(Debug, Clone, Event, Queueable)]
pub struct TransferSettled {
    /// The webhook, such as `transfer.success`.
    pub event: String,
    /// The confirmed transfer.
    pub transfer: Transfer,
}

/// A refund changed state.
#[derive(Debug, Clone, Event, Queueable)]
pub struct RefundUpdated {
    /// The webhook, such as `refund.processed`.
    pub event: String,
    /// The refund, as the webhook describes it.
    pub refund: Refund,
}

#[derive(Deserialize)]
struct Payload {
    event: String,
    #[serde(default)]
    data: Value,
}

/// `POST /api/paystack/webhook`: receive a webhook from Paystack.
///
/// The route:
///
/// 1. Rejects bodies over `PAYSTACK_WEBHOOK_MAX_BYTES`, and sources outside
///    `PAYSTACK_WEBHOOK_ALLOWED_IPS` when it's set.
/// 2. Checks the signature on the raw body in constant time, and answers `401` if it fails.
/// 3. Remembers each event so a replayed or retried webhook is acknowledged but not processed
///    twice.
/// 4. Dispatches [`WebhookReceived`], then [`ChargeSucceeded`] for a confirmed `charge.success`.
///
/// If a listener fails, the event is forgotten and the route answers `500`, so Paystack retries.
pub async fn webhook(
    config: Section<PaystackConfig>,
    paystack: Inject<Paystack>,
    request: Request,
) -> laravel::Result<Response> {
    if !source_allowed(&config.webhook_allowed_ips, request.ip()) {
        tracing::warn!(ip = %request.ip(), "Rejected a Paystack webhook from an address that isn't allowed");
        return Ok(StatusCode::FORBIDDEN.into_response());
    }

    let Some(body) = request.content() else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    if body.len() > config.webhook_max_bytes {
        return Ok(StatusCode::PAYLOAD_TOO_LARGE.into_response());
    }

    let key_id = match check_signature(&config, &request, body) {
        Ok(key_id) => key_id,
        Err(error) => {
            // Never log the body or the header: only the reason.
            tracing::warn!(reason = %error, "Rejected a Paystack webhook");
            return Ok(StatusCode::UNAUTHORIZED.into_response());
        }
    };

    let Ok(payload) = serde_json::from_slice::<Payload>(body) else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };

    let key = replay_key(&payload, body);
    if !cache::add(&key, true, config.webhook_replay_ttl).await? {
        tracing::info!(event = %payload.event, "Ignored a Paystack webhook that was already processed");
        return Ok(StatusCode::OK.into_response());
    }

    if let Err(error) = handle(&config, &paystack, payload, key_id).await {
        // Let Paystack's retry try again.
        cache::forget(&key).await?;
        return Err(error);
    }

    Ok(StatusCode::OK.into_response())
}

pub(crate) fn check_signature(
    config: &PaystackConfig,
    request: &Request,
    body: &[u8],
) -> Result<Option<String>, SignatureError> {
    if let Some(header) = request.header(SIGNATURE_HEADER) {
        let secret = config.webhook_secret.as_ref().ok_or(SignatureError::Missing)?;
        let now = laravel::now().timestamp().as_second();
        let tolerance = config.webhook_tolerance.as_secs();

        return signature::verify(header, body, secret, now, tolerance).map(Some);
    }

    if let Some(header) = request.header(LEGACY_SIGNATURE_HEADER) {
        if !config.legacy_signature_allowed() {
            return Err(SignatureError::LegacyNotAllowed);
        }
        return signature::verify_legacy(header, body, &config.secret_key).map(|()| None);
    }

    Err(SignatureError::Missing)
}

async fn handle(
    config: &PaystackConfig,
    paystack: &Paystack,
    payload: Payload,
    key_id: Option<String>,
) -> laravel::Result<()> {
    let event = payload.event.clone();
    let data = payload.data.clone();

    WebhookReceived {
        event: payload.event,
        data: payload.data,
        key_id,
    }
    .dispatch()
    .await?;

    match event.as_str() {
        "charge.success" => {
            if let Some(charge) = charge_succeeded(config, paystack, data.clone()).await? {
                charge.dispatch().await?;
            }
            // A renewal charge also changes the subscription's next payment date.
            if let Some(code) = subscription_code(&data) {
                subscription_changed(paystack, &event, &code).await?;
            }
        }
        "subscription.create"
        | "subscription.disable"
        | "subscription.not_renew"
        | "invoice.create"
        | "invoice.update"
        | "invoice.payment_failed" => {
            if let Some(code) = subscription_code(&data) {
                subscription_changed(paystack, &event, &code).await?;
            }
        }
        "transfer.success" | "transfer.failed" | "transfer.reversed" => {
            if let Some(settled) = transfer_settled(paystack, &event, &data).await? {
                settled.dispatch().await?;
            }
        }
        "refund.pending" | "refund.processing" | "refund.processed" | "refund.failed" => {
            match serde_json::from_value::<RawRefund>(data)
                .map_err(|_| PaystackError::InvalidResponse)
                .and_then(Refund::try_from)
            {
                Ok(refund) => RefundUpdated { event, refund }.dispatch().await?,
                Err(error) => tracing::warn!(%error, "A refund webhook didn't have the expected fields"),
            }
        }
        _ => {}
    }

    Ok(())
}

/// The subscription code a webhook is about, if any.
fn subscription_code(data: &Value) -> Option<String> {
    let code = data
        .get("subscription_code")
        .or_else(|| {
            data.get("subscription")
                .and_then(|subscription| subscription.get("subscription_code"))
        })
        .and_then(Value::as_str)?;

    validate_code(code, "SUB_").is_ok().then(|| code.to_owned())
}

/// Fetch the subscription from Paystack, store it when billing is on, and dispatch
/// [`SubscriptionChanged`].
///
/// The webhook only says that something changed. The subscription's current state always comes
/// from the API, so events that arrive late or out of order can't roll it back.
async fn subscription_changed(paystack: &Paystack, event: &str, code: &str) -> laravel::Result<()> {
    let subscription = paystack.subscription(code).await?;

    #[cfg(feature = "billable")]
    crate::billable::sync_subscription(&subscription).await?;

    SubscriptionChanged {
        event: event.to_owned(),
        code: subscription.code,
        status: subscription.status,
        amount: subscription.amount,
        plan_code: subscription.plan_code,
        customer_code: subscription.customer_code,
        next_payment_date: subscription.next_payment_date,
    }
    .dispatch()
    .await?;

    Ok(())
}

/// Build [`TransferSettled`] from a transfer webhook, confirming it with the API.
async fn transfer_settled(paystack: &Paystack, event: &str, data: &Value) -> laravel::Result<Option<TransferSettled>> {
    let Some(reference) = data.get("reference").and_then(Value::as_str) else {
        tracing::warn!("A transfer webhook didn't have a reference");
        return Ok(None);
    };
    let claimed_amount = data.get("amount").and_then(Value::as_u64);

    let transfer = match paystack.verify_transfer(reference).await {
        Ok(transfer) => transfer,
        Err(error @ PaystackError::Unavailable) => return Err(error.into()),
        Err(error) => {
            tracing::warn!(%error, "Couldn't confirm a transfer webhook");
            return Err(error.into());
        }
    };

    let expected = match event {
        "transfer.success" => TransferStatus::Success,
        "transfer.failed" => TransferStatus::Failed,
        _ => TransferStatus::Reversed,
    };
    if transfer.status != expected || claimed_amount != Some(transfer.amount.subunits()) {
        tracing::warn!(
            reference = %transfer.reference,
            "A transfer webhook doesn't match the transfer at Paystack, so it was ignored"
        );
        return Ok(None);
    }

    Ok(Some(TransferSettled {
        event: event.to_owned(),
        transfer,
    }))
}

/// Build [`ChargeSucceeded`] from a `charge.success` payload, confirming it with the API.
///
/// Returns `None`, after reporting why, when the payload can't be trusted as a payment.
async fn charge_succeeded(
    config: &PaystackConfig,
    paystack: &Paystack,
    data: Value,
) -> laravel::Result<Option<ChargeSucceeded>> {
    let claimed: Transaction = match serde_json::from_value::<RawTransaction>(data)
        .map_err(|_| PaystackError::InvalidResponse)
        .and_then(Transaction::try_from)
    {
        Ok(transaction) => transaction,
        Err(error) => {
            tracing::warn!(%error, "A charge.success webhook didn't have the expected fields");
            return Ok(None);
        }
    };

    if !config.verify_charges {
        return Ok(claimed.is_paid().then_some(ChargeSucceeded {
            transaction: claimed,
            verified: false,
        }));
    }

    let confirmed = match paystack.verify(&claimed.reference).await {
        Ok(transaction) => transaction,
        // Paystack is down: fail so the webhook is retried later.
        Err(error @ PaystackError::Unavailable) => return Err(error.into()),
        Err(error) => {
            tracing::warn!(reference = %claimed.reference, %error, "Couldn't confirm a charge.success webhook");
            return Err(error.into());
        }
    };

    if !confirmed.is_paid() || confirmed.amount != claimed.amount || confirmed.id != claimed.id {
        tracing::warn!(
            reference = %claimed.reference,
            webhook_amount = %claimed.amount,
            confirmed_amount = %confirmed.amount,
            confirmed_status = %confirmed.status,
            "A charge.success webhook doesn't match the transaction at Paystack, so it was ignored"
        );
        return Ok(None);
    }

    Ok(Some(ChargeSucceeded {
        transaction: confirmed,
        verified: true,
    }))
}

/// The cache key that identifies an event, so the same event is processed once.
///
/// Paystack doesn't send a separate event id, so the event name is combined with the id (or
/// reference) of the object it's about. When neither is present, the whole body is used.
fn replay_key(payload: &Payload, body: &[u8]) -> String {
    let id = match (payload.data.get("id"), payload.data.get("reference")) {
        (Some(Value::Number(id)), _) => Some(id.to_string()),
        (Some(Value::String(id)), _) if !id.is_empty() => Some(id.clone()),
        (_, Some(Value::String(reference))) if !reference.is_empty() => Some(format!("ref:{reference}")),
        _ => None,
    };

    let mut hasher = Sha256::new();
    match id {
        Some(id) => {
            hasher.update(payload.event.as_bytes());
            hasher.update(b"\n");
            hasher.update(id.as_bytes());
        }
        None => hasher.update(body),
    }

    format!("paystack:webhook:{}", hex::encode(hasher.finalize()))
}

fn source_allowed(allowed: &[String], ip: IpAddr) -> bool {
    allowed.is_empty() || allowed.iter().any(|entry| entry.trim().parse::<IpAddr>() == Ok(ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(json: &str) -> Payload {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn the_replay_key_ignores_everything_but_the_event_and_id() {
        let first = r#"{"event":"charge.success","data":{"id":7,"status":"success"}}"#;
        let retried = r#"{"event":"charge.success","data":{"id":7,"status":"success","extra":1}}"#;
        let other_event = r#"{"event":"refund.processed","data":{"id":7}}"#;
        let other_id = r#"{"event":"charge.success","data":{"id":8}}"#;

        let key = |json: &str| replay_key(&payload(json), json.as_bytes());

        assert_eq!(key(first), key(retried));
        assert_ne!(key(first), key(other_event));
        assert_ne!(key(first), key(other_id));
    }

    #[test]
    fn the_replay_key_falls_back_to_the_reference_then_the_body() {
        let by_reference = r#"{"event":"transfer.success","data":{"reference":"abc"}}"#;
        let empty = r#"{"event":"subscription.create","data":{}}"#;
        let key = |json: &str| replay_key(&payload(json), json.as_bytes());

        assert_ne!(key(by_reference), key(empty));
        assert!(key(empty).starts_with("paystack:webhook:"));
    }

    #[test]
    fn an_empty_allow_list_accepts_every_source() {
        let ip: IpAddr = "203.0.113.7".parse().unwrap();

        assert!(source_allowed(&[], ip));
        assert!(source_allowed(&["52.31.139.75".into(), " 203.0.113.7 ".into()], ip));
        assert!(!source_allowed(&["52.31.139.75".into()], ip));
        assert!(!source_allowed(&["not an ip".into()], ip));
    }
}
