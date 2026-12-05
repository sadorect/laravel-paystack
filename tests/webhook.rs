//! Tests for the webhook route.

mod common;

use common::{WEBHOOK, charge_success, sign, sign_at, transaction, verified};
use laravel::event::{self, Event};
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_paystack::{ChargeSucceeded, Currency, Money, Secret, WebhookReceived, signature};
use serde_json::json;

const PING: &str = r#"{"event":"customeridentification.success","data":{"id":42,"customer_code":"CUS_1"}}"#;

#[laravel::test(app = common::create)]
async fn a_signed_webhook_is_accepted_and_dispatched(app: Application) {
    let events = event::fake();

    app.post(WEBHOOK)
        .header("content-type", "application/json")
        .header("paystack-signature", sign(PING))
        .body(PING)
        .await
        .assert_ok();

    events.assert_dispatched_where::<WebhookReceived>(|event| {
        event.event == "customeridentification.success"
            && event.data["id"] == 42
            && event.key_id.as_deref() == Some("whk_test")
    });
}

#[laravel::test(app = common::create)]
async fn an_unsigned_webhook_is_rejected(app: Application) {
    let events = event::fake();

    app.post(WEBHOOK)
        .header("content-type", "application/json")
        .body(PING)
        .await
        .assert_unauthorized();

    events.assert_nothing_dispatched();
}

#[laravel::test(app = common::create)]
async fn a_forged_signature_is_rejected(app: Application) {
    let events = event::fake();
    let forged = signature::sign(
        PING.as_bytes(),
        &Secret::new("whsec_attacker"),
        "whk_test",
        laravel::now().timestamp().as_second(),
    );

    app.post(WEBHOOK)
        .header("paystack-signature", forged)
        .body(PING)
        .await
        .assert_unauthorized();

    events.assert_nothing_dispatched();
}

#[laravel::test(app = common::create)]
async fn a_tampered_body_is_rejected(app: Application) {
    let events = event::fake();
    let tampered = PING.replace("42", "43");

    app.post(WEBHOOK)
        .header("paystack-signature", sign(PING))
        .body(tampered)
        .await
        .assert_unauthorized();

    events.assert_nothing_dispatched();
}

#[laravel::test(app = common::create)]
async fn a_stale_signature_is_rejected(app: Application) {
    let events = event::fake();
    let old = sign_at(PING, laravel::now().timestamp().as_second() - 301);

    app.post(WEBHOOK)
        .header("paystack-signature", old)
        .body(PING)
        .await
        .assert_unauthorized();

    events.assert_nothing_dispatched();
}

#[laravel::test(app = common::create)]
async fn a_replayed_webhook_is_acknowledged_but_processed_once(app: Application) {
    let events = event::fake();

    for _ in 0..3 {
        // Each retry is signed again with a new timestamp, as Paystack does.
        app.post(WEBHOOK)
            .header("paystack-signature", sign(PING))
            .body(PING)
            .await
            .assert_ok();
        app.travel(1.minute());
    }

    events.assert_dispatched_times::<WebhookReceived>(1);
}

#[laravel::test(app = common::create)]
async fn the_legacy_header_is_refused_once_a_signing_secret_is_set(app: Application) {
    let events = event::fake();
    let legacy = signature::sign_legacy(PING.as_bytes(), &Secret::new(common::SECRET_KEY));

    app.post(WEBHOOK)
        .header("x-paystack-signature", legacy)
        .body(PING)
        .await
        .assert_unauthorized();

    events.assert_nothing_dispatched();
}

#[laravel::test(app = the_legacy_header_works_without_a_signing_secret_app)]
async fn the_legacy_header_works_without_a_signing_secret(app: Application) {
    let events = event::fake();
    let legacy = signature::sign_legacy(PING.as_bytes(), &Secret::new(common::SECRET_KEY));

    app.post(WEBHOOK)
        .header("x-paystack-signature", legacy)
        .body(PING)
        .await
        .assert_ok();

    events.assert_dispatched_where::<WebhookReceived>(|event| event.key_id.is_none());
}

#[laravel::test(app = a_legacy_header_with_the_wrong_key_is_rejected_app)]
async fn a_legacy_header_with_the_wrong_key_is_rejected(app: Application) {
    let events = event::fake();
    let legacy = signature::sign_legacy(PING.as_bytes(), &Secret::new("sk_test_wrong"));

    app.post(WEBHOOK)
        .header("x-paystack-signature", legacy)
        .body(PING)
        .await
        .assert_unauthorized();

    events.assert_nothing_dispatched();
}

#[laravel::test(app = an_oversized_body_is_rejected_before_verification_app)]
async fn an_oversized_body_is_rejected_before_verification(app: Application) {
    let events = event::fake();

    app.post(WEBHOOK)
        .header("paystack-signature", sign(PING))
        .body(PING)
        .await
        .assert_status(413);

    events.assert_nothing_dispatched();
}

#[laravel::test(app = sources_outside_the_allow_list_are_refused_app)]
async fn sources_outside_the_allow_list_are_refused(app: Application) {
    let events = event::fake();

    app.post(WEBHOOK)
        .header("paystack-signature", sign(PING))
        .body(PING)
        .with_ip([203, 0, 113, 7])
        .await
        .assert_forbidden();
    events.assert_nothing_dispatched();

    app.post(WEBHOOK)
        .header("paystack-signature", sign(PING))
        .body(PING)
        .with_ip([52, 31, 139, 75])
        .await
        .assert_ok();
    events.assert_dispatched_times::<WebhookReceived>(1);
}

#[laravel::test(app = common::create)]
async fn a_signed_body_that_isnt_json_is_a_bad_request(app: Application) {
    let body = "not json";

    app.post(WEBHOOK)
        .header("paystack-signature", sign(body))
        .body(body)
        .await
        .assert_bad_request();
}

#[laravel::test(app = common::create)]
async fn a_confirmed_charge_dispatches_charge_succeeded(app: Application) {
    let events = event::fake();
    let http = client::fake()
        .with(
            "api.paystack.co/transaction/verify/order-1042",
            verified(transaction(9001, "order-1042", "success", 500_000, "NGN")),
        )
        .prevent_stray_requests();
    let body = charge_success(9001, "order-1042", 500_000, "NGN");

    app.post(WEBHOOK)
        .header("paystack-signature", sign(&body))
        .body(body)
        .await
        .assert_ok();

    http.assert_sent(|request| {
        request.url() == "https://api.paystack.co/transaction/verify/order-1042"
            && request.has_header("authorization", &format!("Bearer {}", common::SECRET_KEY))
    });
    events.assert_dispatched_where::<ChargeSucceeded>(|event| {
        event.verified
            && event.transaction.reference == "order-1042"
            && event.transaction.amount == Money::major(5_000, Currency::Ngn).unwrap()
    });
}

#[laravel::test(app = common::create)]
async fn a_charge_whose_amount_differs_at_paystack_is_ignored(app: Application) {
    let events = event::fake();
    let _http = client::fake().with(
        "api.paystack.co/transaction/verify/*",
        verified(transaction(9001, "order-1042", "success", 100, "NGN")),
    );
    let body = charge_success(9001, "order-1042", 500_000, "NGN");

    app.post(WEBHOOK)
        .header("paystack-signature", sign(&body))
        .body(body)
        .await
        .assert_ok();

    events.assert_dispatched::<WebhookReceived>();
    events.assert_not_dispatched::<ChargeSucceeded>();
}

#[laravel::test(app = common::create)]
async fn a_charge_in_another_currency_at_paystack_is_ignored(app: Application) {
    let events = event::fake();
    let _http = client::fake().with(
        "api.paystack.co/transaction/verify/*",
        verified(transaction(9001, "order-1042", "success", 500_000, "USD")),
    );
    let body = charge_success(9001, "order-1042", 500_000, "NGN");

    app.post(WEBHOOK)
        .header("paystack-signature", sign(&body))
        .body(body)
        .await
        .assert_ok();

    events.assert_not_dispatched::<ChargeSucceeded>();
}

#[laravel::test(app = common::create)]
async fn a_charge_thats_not_paid_at_paystack_is_ignored(app: Application) {
    let events = event::fake();
    let _http = client::fake().with(
        "api.paystack.co/transaction/verify/*",
        verified(transaction(9001, "order-1042", "abandoned", 500_000, "NGN")),
    );
    let body = charge_success(9001, "order-1042", 500_000, "NGN");

    app.post(WEBHOOK)
        .header("paystack-signature", sign(&body))
        .body(body)
        .await
        .assert_ok();

    events.assert_not_dispatched::<ChargeSucceeded>();
}

#[laravel::test(app = common::create)]
async fn when_paystack_is_down_the_webhook_fails_and_can_be_retried(app: Application) {
    let events = event::fake();
    let body = charge_success(9001, "order-1042", 500_000, "NGN");

    {
        let _http = client::fake().with("api.paystack.co/*", client::failed_connection());
        app.post(WEBHOOK)
            .header("paystack-signature", sign(&body))
            .body(body.clone())
            .await
            .assert_status(503);
    }
    events.assert_not_dispatched::<ChargeSucceeded>();

    let _http = client::fake().with(
        "api.paystack.co/transaction/verify/*",
        verified(transaction(9001, "order-1042", "success", 500_000, "NGN")),
    );
    app.post(WEBHOOK)
        .header("paystack-signature", sign(&body))
        .body(body)
        .await
        .assert_ok();

    events.assert_dispatched_times::<ChargeSucceeded>(1);
}

#[laravel::test(app = without_verification_the_charge_is_dispatched_unverified_app)]
async fn without_verification_the_charge_is_dispatched_unverified(app: Application) {
    let events = event::fake();
    let http = client::fake();
    let body = charge_success(9001, "order-1042", 500_000, "NGN");

    app.post(WEBHOOK)
        .header("paystack-signature", sign(&body))
        .body(body)
        .await
        .assert_ok();

    http.assert_nothing_sent();
    events.assert_dispatched_where::<ChargeSucceeded>(|event| !event.verified);
}

#[laravel::test(app = a_failing_listener_lets_paystack_retry_app)]
async fn a_failing_listener_lets_paystack_retry(app: Application) {
    app.post(WEBHOOK)
        .header("paystack-signature", sign(PING))
        .body(PING)
        .await
        .assert_server_error();

    // The event was forgotten, so the retry is processed rather than ignored as a replay.
    let events = event::fake();
    app.post(WEBHOOK)
        .header("paystack-signature", sign(PING))
        .body(PING)
        .await
        .assert_ok();
    events.assert_dispatched_times::<WebhookReceived>(1);
}

#[laravel::test(app = the_webhook_path_can_be_changed_app)]
async fn the_webhook_path_can_be_changed(app: Application) {
    let _events = event::fake();

    app.post("/api/hooks/paystack")
        .header("paystack-signature", sign(PING))
        .body(PING)
        .await
        .assert_ok();
    app.post(WEBHOOK)
        .header("paystack-signature", sign(PING))
        .body(PING)
        .await
        .assert_not_found();
}

#[laravel::test(app = common::create)]
async fn rejections_never_echo_the_payload(app: Application) {
    let body = json!({ "event": "charge.success", "data": { "secret": "sensitive-marker" } }).to_string();

    let response = app
        .post(WEBHOOK)
        .header("paystack-signature", "t=1,v1=whk:00")
        .body(body)
        .await;

    response.assert_unauthorized();
    assert!(!response.text().contains("sensitive-marker"));
}

fn the_legacy_header_works_without_a_signing_secret_app() -> Application {
    common::configure()
        .with_envs([("PAYSTACK_WEBHOOK_SECRET", "")])
        .create()
}

fn a_legacy_header_with_the_wrong_key_is_rejected_app() -> Application {
    common::configure()
        .with_envs([("PAYSTACK_WEBHOOK_SECRET", "")])
        .create()
}

fn an_oversized_body_is_rejected_before_verification_app() -> Application {
    common::configure()
        .with_envs([("PAYSTACK_WEBHOOK_MAX_BYTES", "16")])
        .create()
}

fn sources_outside_the_allow_list_are_refused_app() -> Application {
    common::configure()
        .with_envs([(
            "PAYSTACK_WEBHOOK_ALLOWED_IPS",
            "52.31.139.75,52.49.173.169,52.214.14.220",
        )])
        .create()
}

fn without_verification_the_charge_is_dispatched_unverified_app() -> Application {
    common::configure()
        .with_envs([("PAYSTACK_VERIFY_CHARGES", "false")])
        .create()
}

fn a_failing_listener_lets_paystack_retry_app() -> Application {
    common::configure()
        .with_events(|events, _| {
            events.listen(async |_event: Event<WebhookReceived>| -> laravel::Result<()> { Err(laravel::abort(500)) });
        })
        .create()
}

fn the_webhook_path_can_be_changed_app() -> Application {
    common::configure()
        .with_envs([("PAYSTACK_WEBHOOK_PATH", "/hooks/paystack")])
        .create()
}
