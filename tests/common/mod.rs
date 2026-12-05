#![allow(dead_code, clippy::needless_pass_by_value)]

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel_paystack::{PaystackServiceProvider, Secret, signature};
use serde_json::{Value, json};

pub const SECRET_KEY: &str = "sk_test_0123456789abcdef";
pub const WEBHOOK_SECRET: &str = "whsec_test_signing_secret";
pub const WEBHOOK: &str = "/api/paystack/webhook";

pub fn configure() -> ApplicationBuilder {
    let builder = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("PAYSTACK_SECRET_KEY", SECRET_KEY),
            ("PAYSTACK_WEBHOOK_SECRET", WEBHOOK_SECRET),
        ])
        .with_providers(|providers| {
            providers.add(PaystackServiceProvider);
        });

    // With billing on, subscription webhooks write to the database.
    #[cfg(feature = "billable")]
    let builder = builder.with_env("DATABASE_URL", "sqlite::memory:").refresh_database();

    builder
}

pub fn create() -> Application {
    configure().create()
}

/// Sign a body with the test signing secret at the application's current time.
pub fn sign(body: &str) -> String {
    sign_at(body, laravel::now().timestamp().as_second())
}

pub fn sign_at(body: &str, timestamp: i64) -> String {
    signature::sign(body.as_bytes(), &Secret::new(WEBHOOK_SECRET), "whk_test", timestamp)
}

pub fn charge_success(id: u64, reference: &str, amount: u64, currency: &str) -> String {
    json!({
        "event": "charge.success",
        "data": transaction(id, reference, "success", amount, currency),
    })
    .to_string()
}

pub fn transaction(id: u64, reference: &str, status: &str, amount: u64, currency: &str) -> Value {
    json!({
        "id": id,
        "domain": "test",
        "status": status,
        "reference": reference,
        "amount": amount,
        "currency": currency,
        "channel": "card",
        "paid_at": "2026-12-05T10:00:00.000Z",
        "metadata": "",
        "customer": { "email": "ada@example.com" },
    })
}

pub fn verified(data: Value) -> Value {
    json!({ "status": true, "message": "Verification successful", "data": data })
}

pub fn ok(data: Value) -> Value {
    json!({ "status": true, "message": "ok", "data": data })
}

pub fn plan(code: &str, amount: u64, currency: &str) -> Value {
    json!({
        "plan_code": code,
        "name": "Pro",
        "amount": amount,
        "currency": currency,
        "interval": "monthly",
        "id": 1,
    })
}

pub fn subscription(code: &str, status: &str, customer: &str, plan_code: &str) -> Value {
    json!({
        "id": 7,
        "subscription_code": code,
        "status": status,
        "amount": 500_000,
        "email_token": "tok_secret_123",
        "next_payment_date": "2027-01-05T10:00:00.000Z",
        "plan": { "plan_code": plan_code, "currency": "NGN", "amount": 500_000, "interval": "monthly" },
        "customer": { "customer_code": customer, "email": "ada@example.com" },
    })
}

pub fn transfer(reference: &str, status: &str, amount: u64) -> Value {
    json!({
        "reference": reference,
        "transfer_code": "TRF_abc123",
        "amount": amount,
        "currency": "NGN",
        "status": status,
        "recipient": { "recipient_code": "RCP_abc123" },
    })
}

/// An application with transfers switched on.
pub fn with_transfers() -> ApplicationBuilder {
    configure().with_envs([
        ("PAYSTACK_TRANSFERS_ENABLED", "true"),
        ("PAYSTACK_TRANSFER_LIMITS", "NGN 100000.00"),
        ("PAYSTACK_TRANSFER_APPROVAL", "true"),
    ])
}
