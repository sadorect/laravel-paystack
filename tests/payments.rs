//! Tests for starting and verifying payments.

mod common;

use common::{transaction, verified};
use laravel::http::Method;
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_paystack::{
    Currency, InitializeTransaction, Money, Paystack, PaystackConfig, PaystackError, TransactionStatus,
};
use serde_json::json;

fn naira(amount: u64) -> Money {
    Money::major(amount, Currency::Ngn).unwrap()
}

#[laravel::test(app = common::create)]
async fn initializing_sends_the_amount_in_kobo(app: Application) {
    let http = client::fake()
        .with(
            "api.paystack.co/transaction/initialize",
            json!({
                "status": true,
                "message": "Authorization URL created",
                "data": {
                    "authorization_url": "https://checkout.paystack.com/abc",
                    "access_code": "abc",
                    "reference": "order-1042",
                },
            }),
        )
        .prevent_stray_requests();
    let paystack = app.resolve::<Paystack>().await;

    let started = paystack
        .initialize(
            InitializeTransaction::new("ada@example.com", naira(5_000))
                .reference("order-1042")
                .callback_url("https://shop.example.com/callback")
                .metadata(json!({ "order_id": 1042 })),
        )
        .await
        .unwrap();

    assert_eq!(started.authorization_url, "https://checkout.paystack.com/abc");
    http.assert_sent(|request| {
        request.method() == Method::POST
            && request.url() == "https://api.paystack.co/transaction/initialize"
            && request.has_header("authorization", &format!("Bearer {}", common::SECRET_KEY))
            && request.data()["amount"] == "500000"
            && request.data()["currency"] == "NGN"
            && request.data()["reference"] == "order-1042"
            && request.data()["metadata"]["order_id"] == 1042
    });
}

#[laravel::test(app = common::create)]
async fn invalid_requests_never_reach_paystack(app: Application) {
    let http = client::fake();
    let paystack = app.resolve::<Paystack>().await;

    let cases = [
        InitializeTransaction::new("not-an-email", naira(5)),
        InitializeTransaction::new("ada@example.com", Money::subunit(0, Currency::Ngn)),
        InitializeTransaction::new("ada@example.com", naira(5)).reference("../../admin"),
        InitializeTransaction::new("ada@example.com", naira(5)).reference("a b"),
    ];
    for case in cases {
        assert!(paystack.initialize(case).await.is_err());
    }

    assert!(matches!(
        paystack.verify("../balance").await,
        Err(PaystackError::InvalidReference)
    ));
    assert!(matches!(
        paystack.verify("").await,
        Err(PaystackError::InvalidReference)
    ));
    http.assert_nothing_sent();
}

#[laravel::test(app = common::create)]
async fn paystack_errors_are_reported_without_secrets(app: Application) {
    let _http = client::fake().with(
        "api.paystack.co/*",
        client::response()
            .status(401)
            .json(json!({ "status": false, "message": "Invalid key" })),
    );
    let paystack = app.resolve::<Paystack>().await;

    let error = paystack.verify("order-1042").await.unwrap_err();

    assert!(matches!(error, PaystackError::Api { status: 401, .. }));
    assert!(!error.to_string().contains(common::SECRET_KEY));
}

#[laravel::test(app = common::create)]
async fn verify_payment_accepts_the_exact_amount(app: Application) {
    let _http = client::fake().with(
        "api.paystack.co/transaction/verify/order-1042",
        verified(transaction(9001, "order-1042", "success", 500_000, "NGN")),
    );
    let paystack = app.resolve::<Paystack>().await;

    let paid = paystack.verify_payment("order-1042", naira(5_000)).await.unwrap();

    assert_eq!(paid.id, 9001);
    assert_eq!(paid.customer_email.as_deref(), Some("ada@example.com"));
    assert_eq!(paid.metadata, serde_json::Value::Null);
}

#[laravel::test(app = common::create)]
async fn verify_payment_rejects_underpayment_wrong_currency_and_unpaid(app: Application) {
    let paystack = app.resolve::<Paystack>().await;

    // Charged ₦50 instead of ₦5,000: the classic kobo/naira slip.
    {
        let _http = client::fake().with(
            "api.paystack.co/*",
            verified(transaction(1, "order-1042", "success", 5_000, "NGN")),
        );
        let error = paystack.verify_payment("order-1042", naira(5_000)).await.unwrap_err();
        assert!(matches!(error, PaystackError::AmountMismatch { .. }));
    }

    {
        let _http = client::fake().with(
            "api.paystack.co/*",
            verified(transaction(1, "order-1042", "success", 500_000, "GHS")),
        );
        let error = paystack.verify_payment("order-1042", naira(5_000)).await.unwrap_err();
        assert!(matches!(error, PaystackError::AmountMismatch { .. }));
    }

    {
        let _http = client::fake().with(
            "api.paystack.co/*",
            verified(transaction(1, "order-1042", "failed", 500_000, "NGN")),
        );
        let error = paystack.verify_payment("order-1042", naira(5_000)).await.unwrap_err();
        assert!(matches!(
            error,
            PaystackError::NotPaid {
                status: TransactionStatus::Failed,
                ..
            }
        ));
    }
}

#[laravel::test(app = common::create)]
async fn a_response_for_another_reference_is_refused(app: Application) {
    let _http = client::fake().with(
        "api.paystack.co/*",
        verified(transaction(1, "someone-elses-order", "success", 500_000, "NGN")),
    );
    let paystack = app.resolve::<Paystack>().await;

    assert!(matches!(
        paystack.verify("order-1042").await,
        Err(PaystackError::InvalidResponse)
    ));
}

#[laravel::test(app = common::create)]
async fn secrets_never_appear_in_debug_output(app: Application) {
    let config = laravel::config().section::<PaystackConfig>().clone();
    let paystack = app.resolve::<Paystack>().await;

    for output in [format!("{config:?}"), format!("{paystack:?}")] {
        assert!(!output.contains(common::SECRET_KEY), "{output}");
        assert!(!output.contains(common::WEBHOOK_SECRET), "{output}");
        assert!(output.contains("[redacted]"));
    }
}

#[laravel::test]
async fn a_public_key_in_place_of_the_secret_key_stops_boot() {
    let error = common::configure()
        .with_envs([("PAYSTACK_SECRET_KEY", "pk_test_oops")])
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();

    assert!(error.contains("PAYSTACK_SECRET_KEY"));
    assert!(!error.contains("pk_test_oops"));
}

#[laravel::test]
async fn a_short_replay_window_stops_boot() {
    let error = common::configure()
        .with_envs([("PAYSTACK_WEBHOOK_REPLAY_TTL", "60")])
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();

    assert!(error.contains("PAYSTACK_WEBHOOK_REPLAY_TTL"));
}

#[laravel::test]
async fn disabling_both_signatures_stops_boot() {
    let error = common::configure()
        .with_envs([
            ("PAYSTACK_WEBHOOK_SECRET", ""),
            ("PAYSTACK_WEBHOOK_ALLOW_LEGACY", "false"),
        ])
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();

    assert!(error.contains("PAYSTACK_WEBHOOK_SECRET"));
}

#[laravel::test]
async fn a_valid_configuration_boots() {
    common::configure().create().boot().await.unwrap();
}
