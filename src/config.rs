//! The `PAYSTACK_*` configuration section.

use laravel::config::Section;
use laravel::time::ExactDuration;

use crate::Secret;

/// Settings for Paystack, read from `PAYSTACK_*` environment variables.
///
/// | Variable | Default | Meaning |
/// | --- | --- | --- |
/// | `PAYSTACK_SECRET_KEY` | required | Your `sk_live_…` or `sk_test_…` key, for API calls |
/// | `PAYSTACK_PUBLIC_KEY` | none | Your `pk_…` key, for Paystack's inline checkout |
/// | `PAYSTACK_WEBHOOK_SECRET` | none | Your `whsec_…` webhook signing secret |
/// | `PAYSTACK_WEBHOOK_ALLOW_LEGACY` | only without a signing secret | Accept the older `X-Paystack-Signature` header |
/// | `PAYSTACK_WEBHOOK_PATH` | `/paystack/webhook` | The webhook route, inside the `api` group |
/// | `PAYSTACK_WEBHOOK_TOLERANCE` | 300 seconds | How old a signed timestamp may be |
/// | `PAYSTACK_WEBHOOK_MAX_BYTES` | 262144 | The largest webhook body accepted |
/// | `PAYSTACK_WEBHOOK_REPLAY_TTL` | 10080 minutes | How long event ids are remembered |
/// | `PAYSTACK_WEBHOOK_ALLOWED_IPS` | none | Comma-separated source IPs to accept, if set |
/// | `PAYSTACK_VERIFY_CHARGES` | `true` | Re-check `charge.success` events with the API |
/// | `PAYSTACK_TRANSFERS_ENABLED` | `false` | Allow sending money out |
/// | `PAYSTACK_TRANSFER_LIMITS` | none | Largest transfer per currency, such as `NGN 500000.00` |
/// | `PAYSTACK_TRANSFER_APPROVAL` | `false` | Register the transfer approval route |
/// | `PAYSTACK_TRANSFER_APPROVAL_PATH` | `/paystack/transfer-approval` | Its path, inside the `api` group |
/// | `PAYSTACK_TIMEOUT` | 15 seconds | How long to wait for Paystack's API |
// `Debug` is safe to derive: `Secret` fields print as `[redacted]`.
#[derive(Debug, Clone, Section)]
pub struct PaystackConfig {
    /// The secret key used to call Paystack's API.
    #[env("PAYSTACK_SECRET_KEY", required)]
    pub secret_key: Secret,

    /// The public key, for front-end checkout. It isn't secret.
    #[env("PAYSTACK_PUBLIC_KEY")]
    pub public_key: Option<String>,

    /// The webhook signing secret (`whsec_…`) that signs the `Paystack-Signature` header.
    #[env("PAYSTACK_WEBHOOK_SECRET")]
    pub webhook_secret: Option<Secret>,

    /// Whether to accept the deprecated `X-Paystack-Signature` header, which is keyed with the
    /// secret key and has no timestamp. When unset, it's accepted only while no signing secret is
    /// configured.
    #[env("PAYSTACK_WEBHOOK_ALLOW_LEGACY")]
    pub allow_legacy_signature: Option<bool>,

    /// The path of the webhook route, registered in the `api` group (so `/api` is prepended).
    #[env("PAYSTACK_WEBHOOK_PATH", default = "/paystack/webhook")]
    pub webhook_path: String,

    /// How far a signed webhook's timestamp may be from the current time.
    #[env("PAYSTACK_WEBHOOK_TOLERANCE", seconds, default = 300)]
    pub webhook_tolerance: ExactDuration,

    /// The largest webhook body accepted, in bytes.
    #[env("PAYSTACK_WEBHOOK_MAX_BYTES", default = 262_144)]
    pub webhook_max_bytes: usize,

    /// How long processed webhook events are remembered to reject replays. Paystack retries for
    /// up to 72 hours, so keep this longer than that.
    #[env("PAYSTACK_WEBHOOK_REPLAY_TTL", minutes, default = 10_080)]
    pub webhook_replay_ttl: ExactDuration,

    /// Source IPs allowed to call the webhook. Empty accepts any source. Only set this when the
    /// application sees real client IPs (configure trusted proxies first).
    #[env("PAYSTACK_WEBHOOK_ALLOWED_IPS", separator = ",")]
    pub webhook_allowed_ips: Vec<String>,

    /// Whether to confirm each `charge.success` event with Paystack's verify endpoint before
    /// dispatching [`ChargeSucceeded`](crate::ChargeSucceeded).
    #[env("PAYSTACK_VERIFY_CHARGES", default = true)]
    pub verify_charges: bool,

    /// Whether this application may send money out with transfers. Off by default.
    #[env("PAYSTACK_TRANSFERS_ENABLED", default = false)]
    pub transfers_enabled: bool,

    /// The largest single transfer per currency, such as `NGN 500000.00,GHS 20000.00`. When set,
    /// transfers in a currency that isn't listed are refused.
    #[env("PAYSTACK_TRANSFER_LIMITS", separator = ",")]
    pub transfer_limits: Vec<String>,

    /// Whether to register the transfer approval route.
    #[env("PAYSTACK_TRANSFER_APPROVAL", default = false)]
    pub transfer_approval: bool,

    /// The path of the transfer approval route, inside the `api` group.
    #[env("PAYSTACK_TRANSFER_APPROVAL_PATH", default = "/paystack/transfer-approval")]
    pub transfer_approval_path: String,

    /// How long to wait for Paystack's API.
    #[env("PAYSTACK_TIMEOUT", seconds, default = 15)]
    pub timeout: ExactDuration,
}

impl PaystackConfig {
    /// Whether the deprecated `X-Paystack-Signature` header is accepted.
    #[must_use]
    pub fn legacy_signature_allowed(&self) -> bool {
        self.allow_legacy_signature.unwrap_or(self.webhook_secret.is_none())
    }

    /// Whether the secret key is a live-mode key.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.secret_key.expose().starts_with("sk_live_")
    }
}
