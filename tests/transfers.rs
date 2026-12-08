//! Tests for transfers and transfer approval.

mod common;

use common::{ok, transfer};
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_paystack::{Currency, InitiateTransfer, Money, Paystack, PaystackError, TransferStatus};
use serde_json::json;

const APPROVAL: &str = "/api/paystack/transfer-approval";

fn naira(amount: u64) -> Money {
    Money::major(amount, Currency::Ngn).unwrap()
}

fn transfers_app() -> Application {
    common::with_transfers().create()
}

#[laravel::test(app = common::create)]
async fn transfers_are_off_by_default(app: Application) {
    let http = client::fake();
    let paystack = app.resolve::<Paystack>().await;

    let error = paystack
        .transfer(InitiateTransfer::new("RCP_abc123", naira(100), "payout-1"))
        .await
        .unwrap_err();

    assert!(matches!(error, PaystackError::TransfersDisabled));
    http.assert_nothing_sent();
}

#[laravel::test(app = transfers_app)]
async fn check_transfer_refuses_without_calling_paystack(app: Application) {
    let http = client::fake();
    let paystack = app.resolve::<Paystack>().await;

    assert!(paystack.check_transfer(naira(100_000)).is_ok());
    assert!(matches!(
        paystack.check_transfer(naira(100_001)),
        Err(PaystackError::TransferLimitExceeded { .. })
    ));
    assert!(matches!(
        paystack.check_transfer(Money::major(10, Currency::Usd).unwrap()),
        Err(PaystackError::UnsupportedCurrency { .. })
    ));
    assert!(matches!(
        paystack.check_transfer(naira(0)),
        Err(PaystackError::InvalidAmount(_))
    ));
    http.assert_nothing_sent();
}

#[laravel::test(app = common::create)]
async fn check_transfer_refuses_when_transfers_are_off(app: Application) {
    let paystack = app.resolve::<Paystack>().await;

    assert!(matches!(
        paystack.check_transfer(naira(100)),
        Err(PaystackError::TransfersDisabled)
    ));
}

#[laravel::test(app = transfers_app)]
async fn a_transfer_is_sent_from_the_balance(app: Application) {
    let http = client::fake().with(
        "api.paystack.co/transfer",
        ok(transfer("payout-1", "pending", 1_000_000)),
    );
    let paystack = app.resolve::<Paystack>().await;

    let sent = paystack
        .transfer(InitiateTransfer::new("RCP_abc123", naira(10_000), "payout-1").reason("Weekly payout"))
        .await
        .unwrap();

    assert_eq!(sent.status, TransferStatus::Pending);
    assert_eq!(sent.amount, naira(10_000));
    http.assert_sent(|request| {
        request.data()["source"] == "balance"
            && request.data()["amount"] == 1_000_000
            && request.data()["currency"] == "NGN"
            && request.data()["recipient"] == "RCP_abc123"
            && request.data()["reference"] == "payout-1"
    });
}

#[laravel::test(app = transfers_app)]
async fn transfers_above_the_limit_or_in_unlisted_currencies_are_refused(app: Application) {
    let http = client::fake();
    let paystack = app.resolve::<Paystack>().await;

    let over = paystack
        .transfer(InitiateTransfer::new("RCP_abc123", naira(100_001), "payout-2"))
        .await;
    assert!(matches!(over, Err(PaystackError::TransferLimitExceeded { .. })));

    let cedis = Money::major(10, Currency::Ghs).unwrap();
    let unlisted = paystack
        .transfer(InitiateTransfer::new("RCP_abc123", cedis, "payout-3"))
        .await;
    assert!(matches!(unlisted, Err(PaystackError::TransferLimitExceeded { .. })));

    let dollars = Money::major(10, Currency::Usd).unwrap();
    let unsupported = paystack
        .transfer(InitiateTransfer::new("RCP_abc123", dollars, "payout-4"))
        .await;
    assert!(matches!(unsupported, Err(PaystackError::UnsupportedCurrency { .. })));

    http.assert_nothing_sent();
}

#[laravel::test(app = transfers_app)]
async fn bad_references_and_recipients_are_refused(app: Application) {
    let http = client::fake();
    let paystack = app.resolve::<Paystack>().await;

    for (recipient, reference) in [
        ("RCP_abc123", "Payout-1"),
        ("RCP_abc123", "a/b"),
        ("ACCT_abc", "payout-1"),
        ("RCP_abc123", ""),
    ] {
        assert!(
            paystack
                .transfer(InitiateTransfer::new(recipient, naira(1), reference))
                .await
                .is_err()
        );
    }
    http.assert_nothing_sent();
}

#[laravel::test(app = transfers_app)]
async fn reusing_a_reference_for_a_different_transfer_is_refused(app: Application) {
    let http = client::fake().with("api.paystack.co/transfer", ok(transfer("payout-5", "pending", 10_000)));
    let paystack = app.resolve::<Paystack>().await;

    paystack
        .transfer(InitiateTransfer::new("RCP_abc123", naira(100), "payout-5"))
        .await
        .unwrap();

    // The same transfer again is passed to Paystack, whose idempotency answers it.
    paystack
        .transfer(InitiateTransfer::new("RCP_abc123", naira(100), "payout-5"))
        .await
        .unwrap();

    // A different amount under the same reference never reaches Paystack.
    let changed = paystack
        .transfer(InitiateTransfer::new("RCP_abc123", naira(200), "payout-5"))
        .await;
    assert!(matches!(changed, Err(PaystackError::InvalidReference)));
    http.assert_sent_count(2);
}

#[laravel::test(app = transfers_app)]
async fn the_approval_route_approves_only_recorded_transfers(app: Application) {
    let _http = client::fake().with(
        "api.paystack.co/transfer",
        ok(transfer("payout-6", "pending", 1_000_000)),
    );
    let paystack = app.resolve::<Paystack>().await;
    paystack
        .transfer(InitiateTransfer::new("RCP_abc123", naira(10_000), "payout-6"))
        .await
        .unwrap();

    let approve = |body: serde_json::Value| {
        app.post(APPROVAL)
            .header("content-type", "application/json")
            .body(body.to_string())
    };

    approve(json!({ "reference": "payout-6", "amount": 1_000_000, "currency": "NGN", "recipient": "RCP_abc123" }))
        .await
        .assert_ok();

    // Unknown reference, changed amount, other recipient or currency: all rejected.
    approve(json!({ "reference": "payout-x", "amount": 1_000_000 }))
        .await
        .assert_bad_request();
    approve(json!({ "reference": "payout-6", "amount": 9_000_000 }))
        .await
        .assert_bad_request();
    approve(json!({ "reference": "payout-6", "amount": 1_000_000, "recipient": "RCP_attacker" }))
        .await
        .assert_bad_request();
    approve(json!({ "reference": "payout-6", "amount": 1_000_000, "currency": "GHS" }))
        .await
        .assert_bad_request();
    approve(json!({ "something": "else" })).await.assert_bad_request();

    // A bulk request is approved only if every transfer is recorded.
    approve(json!({ "transfers": [
        { "reference": "payout-6", "amount": 1_000_000 },
        { "reference": "payout-unknown", "amount": 1 },
    ] }))
    .await
    .assert_bad_request();
}

#[laravel::test(app = transfers_app)]
async fn the_approval_route_rejects_a_bad_signature(app: Application) {
    let _http = client::fake().with("api.paystack.co/transfer", ok(transfer("payout-7", "pending", 10_000)));
    let paystack = app.resolve::<Paystack>().await;
    paystack
        .transfer(InitiateTransfer::new("RCP_abc123", naira(100), "payout-7"))
        .await
        .unwrap();
    let body = json!({ "reference": "payout-7", "amount": 10_000 }).to_string();

    app.post(APPROVAL)
        .header("paystack-signature", "t=1,v1=whk:00")
        .body(body.clone())
        .await
        .assert_bad_request();
    app.post(APPROVAL)
        .header("paystack-signature", common::sign(&body))
        .body(body)
        .await
        .assert_ok();
}

#[laravel::test(app = common::create)]
async fn the_approval_route_is_off_by_default(app: Application) {
    app.post(APPROVAL).body("{}").await.assert_not_found();
}

#[laravel::test(app = transfers_app)]
async fn otps_are_finalized_and_checked(app: Application) {
    let http = client::fake().with(
        "api.paystack.co/transfer/finalize_transfer",
        ok(transfer("payout-8", "success", 10_000)),
    );
    let paystack = app.resolve::<Paystack>().await;

    assert!(paystack.finalize_transfer("TRF_abc123", "12a").await.is_err());
    assert!(paystack.finalize_transfer("RCP_abc123", "123456").await.is_err());
    http.assert_nothing_sent();

    let done = paystack.finalize_transfer("TRF_abc123", "123456").await.unwrap();
    assert_eq!(done.status, TransferStatus::Success);
}

#[laravel::test(app = common::create)]
async fn accounts_are_resolved_before_paying(app: Application) {
    let http = client::fake().with(
        "api.paystack.co/bank/resolve*",
        ok(json!({ "account_number": "0001234567", "account_name": "ADA LOVELACE", "bank_id": 9 })),
    );
    let paystack = app.resolve::<Paystack>().await;

    let account = paystack.resolve_account("0001234567", "058").await.unwrap();
    assert_eq!(account.account_name, "ADA LOVELACE");
    http.assert_sent(|request| {
        request.url().contains("account_number=0001234567") && request.url().contains("bank_code=058")
    });

    assert!(paystack.resolve_account("0001234567&x=1", "058").await.is_err());
    http.assert_sent_count(1);
}

#[laravel::test]
async fn invalid_transfer_limits_stop_boot() {
    let error = common::configure()
        .with_envs([("PAYSTACK_TRANSFER_LIMITS", "lots of naira")])
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();

    assert!(error.contains("PAYSTACK_TRANSFER_LIMITS"));
}
