//! Paystack payments and signed webhooks for [Laravel Rust](https://github.com/laravel/rust-framework).
//!
//! - **Payments:** start a transaction with [`Paystack::initialize`], send the customer to the
//!   checkout URL, then confirm it on your server with [`Paystack::verify_payment`].
//! - **Subscriptions:** plans and subscriptions on [`Paystack`], plus Cashier-style billing with
//!   the `billable` feature.
//! - **Transfers, splits and refunds:** [`Paystack::transfer`], [`Paystack::create_split`] and
//!   [`Paystack::refund`], each with guards against sending or refunding the wrong amount.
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

#[cfg(feature = "billable")]
pub mod billable;
mod client;
mod config;
mod money;
mod provider;
mod refunds;
mod secret;
pub mod signature;
mod splits;
mod subscriptions;
mod transfers;
mod webhook;

#[cfg(feature = "billable")]
pub use billable::{Billable, Billing, BillingError, PaystackCustomer, PaystackSubscription};
pub use client::{
    API_BASE_URL, Bearer, InitializeTransaction, InitializedTransaction, Paystack, PaystackError, Split, Transaction,
    TransactionStatus,
};
pub use config::PaystackConfig;
pub use money::{Currency, Money, MoneyError};
pub use provider::PaystackServiceProvider;
pub use refunds::{CreateRefund, Refund, RefundStatus};
pub use secret::Secret;
pub use splits::{CreateSplit, CreateSubaccount, Percentage, SavedSplit, SplitBearer, SplitShares, Subaccount};
pub use subscriptions::{CreatePlan, Customer, Interval, Plan, Subscription, SubscriptionStatus};
pub use transfers::{
    CreateRecipient, InitiateTransfer, Recipient, RecipientType, ResolvedAccount, Transfer, TransferStatus,
    transfer_approval,
};
pub use webhook::{ChargeSucceeded, RefundUpdated, SubscriptionChanged, TransferSettled, WebhookReceived, webhook};
