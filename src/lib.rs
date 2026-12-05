//! Paystack payments and signed webhooks for [Laravel Rust](https://github.com/laravel/rust-framework).
//!
//! - **Payments:** start a transaction with [`Paystack::initialize`], send the customer to the
//!   checkout URL, then confirm it on your server with [`Paystack::verify_payment`].
//! - **Webhooks:** a route at `/api/paystack/webhook` checks each webhook's signature, ignores
//!   replays, and dispatches [`WebhookReceived`] and [`ChargeSucceeded`] events.
//! - **Money:** amounts are [`Money`], so kobo and naira can't be mixed up.
//! - **Secrets:** keys are [`Secret`]s, which never appear in logs or debug output.
//!
//! Register the provider in `src/app.rs`:
//!
//! ```ignore
//! Application::configure()
//!     .with_providers(|providers| {
//!         providers.add(laravel_paystack::PaystackServiceProvider);
//!     })
//! ```

mod client;
mod config;
mod money;
mod provider;
mod secret;
pub mod signature;
mod webhook;

pub use client::{
    API_BASE_URL, InitializeTransaction, InitializedTransaction, Paystack, PaystackError, Transaction,
    TransactionStatus,
};
pub use config::PaystackConfig;
pub use money::{Currency, Money, MoneyError};
pub use provider::PaystackServiceProvider;
pub use secret::Secret;
pub use webhook::{ChargeSucceeded, WebhookReceived, webhook};
