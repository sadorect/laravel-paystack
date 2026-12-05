#![allow(dead_code, clippy::needless_pass_by_value)]

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel_paystack::{PaystackServiceProvider, Secret, signature};
use serde_json::{Value, json};

pub const SECRET_KEY: &str = "sk_test_0123456789abcdef";
pub const WEBHOOK_SECRET: &str = "whsec_test_signing_secret";
pub const WEBHOOK: &str = "/api/paystack/webhook";

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("PAYSTACK_SECRET_KEY", SECRET_KEY),
            ("PAYSTACK_WEBHOOK_SECRET", WEBHOOK_SECRET),
        ])
        .with_providers(|providers| {
            providers.add(PaystackServiceProvider);
        })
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
