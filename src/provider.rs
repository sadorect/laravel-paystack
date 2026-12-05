//! The service provider that wires the package into an application.

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::{Paystack, PaystackConfig, webhook};

/// Registers the Paystack config section, the [`Paystack`] client and the webhook route.
pub struct PaystackServiceProvider;

impl ServiceProvider for PaystackServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.singleton(async |app| Ok(Paystack::new(app.config().section::<PaystackConfig>())));

        let path = app.config().section::<PaystackConfig>().webhook_path.clone();
        app.routing().api(move |route| {
            route.post(&path, webhook);
        });
    }

    // The trait's `boot` is async; these checks just don't need to await anything.
    #[allow(clippy::unused_async_trait_impl)]
    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config().section::<PaystackConfig>();

        // Messages name the variable, never its value.
        let key = config.secret_key.expose();
        if !(key.starts_with("sk_live_") || key.starts_with("sk_test_")) {
            return Err(laravel::abort_with(
                500,
                "PAYSTACK_SECRET_KEY must be a secret key starting with sk_live_ or sk_test_.",
            ));
        }

        if let Some(secret) = &config.webhook_secret
            && !secret.expose().starts_with("whsec_")
        {
            return Err(laravel::abort_with(
                500,
                "PAYSTACK_WEBHOOK_SECRET must be a webhook signing secret starting with whsec_.",
            ));
        }

        if !config.webhook_path.starts_with('/') {
            return Err(laravel::abort_with(500, "PAYSTACK_WEBHOOK_PATH must start with `/`."));
        }

        if config.webhook_replay_ttl.as_secs() < 72 * 60 * 60 {
            return Err(laravel::abort_with(
                500,
                "PAYSTACK_WEBHOOK_REPLAY_TTL must be at least 72 hours (4320 minutes), because Paystack retries webhooks for that long.",
            ));
        }

        if config.webhook_secret.is_none() && !config.legacy_signature_allowed() {
            return Err(laravel::abort_with(
                500,
                "Set PAYSTACK_WEBHOOK_SECRET, or allow the legacy signature, or no webhook can be verified.",
            ));
        }

        if config
            .webhook_allowed_ips
            .iter()
            .any(|ip| ip.trim().parse::<std::net::IpAddr>().is_err())
        {
            return Err(laravel::abort_with(
                500,
                "PAYSTACK_WEBHOOK_ALLOWED_IPS must be a comma-separated list of IP addresses.",
            ));
        }

        Ok(())
    }
}
