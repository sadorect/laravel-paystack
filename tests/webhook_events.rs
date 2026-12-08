//! Tests for the typed events the webhook route dispatches.

mod common;

use common::{WEBHOOK, ok, sign, subscription, transfer};
use laravel::event;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel_paystack::{
    Currency, Money, RefundStatus, RefundUpdated, SubscriptionChanged, SubscriptionStatus, TransferSettled,
    TransferStatus,
};
use serde_json::json;

async fn deliver(app: &Application, body: &str) -> TestResponse {
    app.post(WEBHOOK)
        .header("paystack-signature", sign(body))
        .body(body.to_owned())
        .await
}

#[laravel::test(app = common::create)]
async fn subscription_webhooks_dispatch_the_state_from_the_api(app: Application) {
    let events = event::fake();
    // The webhook claims "active", but the API says it's been cancelled since: the API wins.
    let http = client::fake().with(
        "api.paystack.co/subscription/SUB_abc",
        ok(subscription("SUB_abc", "non-renewing", "CUS_ada", "PLN_pro")),
    );
    let body =
        json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_abc", "status": "active" } })
            .to_string();

    deliver(&app, &body).await.assert_ok();

    http.assert_sent_count(1);
    events.assert_dispatched_where::<SubscriptionChanged>(|event| {
        event.event == "subscription.create"
            && event.code == "SUB_abc"
            && event.status == SubscriptionStatus::NonRenewing
    });
}

#[laravel::test(app = common::create)]
async fn invoice_webhooks_find_the_nested_subscription(app: Application) {
    let events = event::fake();
    let _http = client::fake().with(
        "api.paystack.co/subscription/SUB_abc",
        ok(subscription("SUB_abc", "attention", "CUS_ada", "PLN_pro")),
    );
    let body = json!({
        "event": "invoice.payment_failed",
        "data": { "invoice_code": "INV_1", "subscription": { "subscription_code": "SUB_abc" } },
    })
    .to_string();

    deliver(&app, &body).await.assert_ok();

    events.assert_dispatched_where::<SubscriptionChanged>(|event| event.status == SubscriptionStatus::Attention);
}

#[laravel::test(app = common::create)]
async fn a_malformed_subscription_code_is_never_fetched(app: Application) {
    let events = event::fake();
    let http = client::fake();
    let body = json!({ "event": "subscription.disable", "data": { "subscription_code": "../../balance" } }).to_string();

    deliver(&app, &body).await.assert_ok();

    http.assert_nothing_sent();
    events.assert_not_dispatched::<SubscriptionChanged>();
}

#[laravel::test(app = common::create)]
async fn transfer_webhooks_are_confirmed_with_the_api(app: Application) {
    let events = event::fake();
    let _http = client::fake().with(
        "api.paystack.co/transfer/verify/payout-1",
        ok(transfer("payout-1", "success", 10_000)),
    );
    let body =
        json!({ "event": "transfer.success", "data": { "reference": "payout-1", "amount": 10_000 } }).to_string();

    deliver(&app, &body).await.assert_ok();

    events.assert_dispatched_where::<TransferSettled>(|event| {
        event.event == "transfer.success" && event.transfer.status == TransferStatus::Success
    });
}

#[laravel::test(app = common::create)]
async fn a_transfer_webhook_that_disagrees_with_the_api_is_ignored(app: Application) {
    let events = event::fake();
    let _http = client::fake().with(
        "api.paystack.co/transfer/verify/*",
        ok(transfer("payout-1", "failed", 10_000)),
    );
    let claims_success =
        json!({ "event": "transfer.success", "data": { "reference": "payout-1", "amount": 10_000 } }).to_string();
    let wrong_amount =
        json!({ "event": "transfer.failed", "data": { "reference": "payout-1", "amount": 99 } }).to_string();

    deliver(&app, &claims_success).await.assert_ok();
    deliver(&app, &wrong_amount).await.assert_ok();

    events.assert_not_dispatched::<TransferSettled>();
}

#[laravel::test(app = common::create)]
async fn refund_webhooks_accept_ids_and_amounts_sent_as_strings(app: Application) {
    // The shape Paystack's test mode sent for refund.pending on 2026-12-08.
    let events = event::fake();
    let body = json!({
        "event": "refund.pending",
        "data": { "id": "19528079", "amount": "50000", "currency": "NGN", "status": "pending", "transaction_reference": "order-1" },
    })
    .to_string();

    deliver(&app, &body).await.assert_ok();

    events.assert_dispatched_where::<RefundUpdated>(|event| {
        event.refund.id == 19_528_079
            && event.refund.amount == Money::subunit(50_000, Currency::Ngn)
            && event.refund.status == RefundStatus::Pending
    });
}

#[laravel::test(app = common::create)]
async fn refund_webhooks_dispatch_refund_updated(app: Application) {
    let events = event::fake();
    let body = json!({
        "event": "refund.processed",
        "data": { "id": 77, "amount": 500_000, "currency": "NGN", "status": "processed", "transaction_reference": "order-1" },
    })
    .to_string();

    deliver(&app, &body).await.assert_ok();

    events.assert_dispatched_where::<RefundUpdated>(|event| {
        event.refund.status == RefundStatus::Processed
            && event.refund.transaction_reference.as_deref() == Some("order-1")
    });
}
