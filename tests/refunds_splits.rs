//! Tests for refunds, subaccounts and splits.

mod common;

use common::{ok, transaction, verified};
use laravel::http::client::{self, Request};
use laravel::testing::prelude::*;
use laravel_paystack::{
    CreateRefund, CreateSplit, CreateSubaccount, Currency, Money, Paystack, PaystackError, Percentage, RefundStatus,
    SplitBearer, SplitShares,
};
use serde_json::json;

fn naira(amount: u64) -> Money {
    Money::major(amount, Currency::Ngn).unwrap()
}

fn paid_order() -> client::HttpFake {
    client::fake()
        .with(
            "api.paystack.co/transaction/verify/order-1",
            verified(transaction(1, "order-1", "success", 500_000, "NGN")),
        )
        .with("api.paystack.co/refund", |request: &Request| {
            ok(json!({
                "id": 77,
                "amount": request.data()["amount"],
                "currency": "NGN",
                "status": "pending",
                "transaction": { "reference": "order-1" },
            }))
        })
}

#[laravel::test(app = common::create)]
async fn a_full_refund_refunds_what_was_paid(app: Application) {
    let http = paid_order();
    let paystack = app.resolve::<Paystack>().await;

    let refund = paystack
        .refund(CreateRefund::full("order-1").customer_note("Out of stock"))
        .await
        .unwrap();

    assert_eq!(refund.amount, naira(5_000));
    assert_eq!(refund.status, RefundStatus::Pending);
    assert_eq!(refund.transaction_reference.as_deref(), Some("order-1"));
    http.assert_sent(|request| {
        request.url().ends_with("/refund")
            && request.data()["transaction"] == "order-1"
            && request.data()["amount"] == 500_000
            && request.data()["currency"] == "NGN"
    });
}

#[laravel::test(app = common::create)]
async fn refunds_cant_exceed_the_payment_or_change_currency(app: Application) {
    let http = paid_order();
    let paystack = app.resolve::<Paystack>().await;

    let too_much = paystack.refund(CreateRefund::partial("order-1", naira(5_001))).await;
    assert!(matches!(too_much, Err(PaystackError::RefundExceedsPayment { .. })));

    let dollars = paystack
        .refund(CreateRefund::partial(
            "order-1",
            Money::major(10, Currency::Usd).unwrap(),
        ))
        .await;
    assert!(dollars.is_err());

    http.assert_not_sent(|request| request.url().ends_with("/refund"));

    paystack
        .refund(CreateRefund::partial("order-1", naira(1_000)))
        .await
        .unwrap();
}

#[laravel::test(app = common::create)]
async fn unpaid_transactions_cant_be_refunded(app: Application) {
    let http = client::fake().with(
        "api.paystack.co/transaction/verify/*",
        verified(transaction(1, "order-1", "abandoned", 500_000, "NGN")),
    );
    let paystack = app.resolve::<Paystack>().await;

    assert!(matches!(
        paystack.refund(CreateRefund::full("order-1")).await,
        Err(PaystackError::NotPaid { .. })
    ));
    http.assert_not_sent(|request| request.url().ends_with("/refund"));
}

#[laravel::test(app = common::create)]
async fn subaccounts_send_exact_percentages(app: Application) {
    let http = client::fake().with(
        "api.paystack.co/subaccount",
        ok(json!({ "subaccount_code": "ACCT_vendor", "business_name": "Vendor", "is_verified": true })),
    );
    let paystack = app.resolve::<Paystack>().await;

    let created = paystack
        .create_subaccount(CreateSubaccount::new(
            "Vendor",
            "058",
            "0001234567",
            Percentage::from_basis_points(1250).unwrap(),
        ))
        .await
        .unwrap();

    assert_eq!(created.code, "ACCT_vendor");
    http.assert_sent(|request| {
        request.data()["percentage_charge"] == 12.5 && request.data()["settlement_bank"] == "058"
    });
}

#[laravel::test(app = common::create)]
async fn splits_are_created_with_typed_shares(app: Application) {
    let http = client::fake().with(
        "api.paystack.co/split",
        ok(json!({ "split_code": "SPL_abc", "name": "Marketplace", "currency": "NGN" })),
    );
    let paystack = app.resolve::<Paystack>().await;

    let split = paystack
        .create_split(
            CreateSplit::new(
                "Marketplace",
                Currency::Ngn,
                SplitShares::Flat(vec![("ACCT_a".into(), naira(300)), ("ACCT_b".into(), naira(200))]),
            )
            .bearer(SplitBearer::Subaccount("ACCT_a".into())),
        )
        .await
        .unwrap();

    assert_eq!(split.code, "SPL_abc");
    http.assert_sent(|request| {
        request.data()["type"] == "flat"
            && request.data()["subaccounts"][0]["share"] == 30_000
            && request.data()["bearer_type"] == "subaccount"
            && request.data()["bearer_subaccount"] == "ACCT_a"
    });
}
