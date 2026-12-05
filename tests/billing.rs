//! Tests for Cashier-style billing with stored subscriptions.

#![cfg(feature = "billable")]

mod common;

use common::{WEBHOOK, ok, plan, sign, subscription};
use laravel::http::client::{self, HttpFake};
use laravel::testing::prelude::*;
use laravel_paystack::billable::INCOMPLETE;
use laravel_paystack::{Billable, BillingError, Paystack, PaystackCustomer, PaystackSubscription};
use serde_json::json;

struct User {
    id: i64,
    email: String,
}

impl Billable for User {
    const BILLABLE_TYPE: &'static str = "users";

    fn billable_id(&self) -> i64 {
        self.id
    }

    fn billing_email(&self) -> String {
        self.email.clone()
    }
}

fn ada() -> User {
    User {
        id: 1,
        email: "ada@example.com".into(),
    }
}

fn create() -> Application {
    common::configure().create()
}

/// Paystack's side of a checkout for the "pro" plan.
fn paystack_checkout() -> HttpFake {
    client::fake()
        .with("api.paystack.co/plan/PLN_pro", ok(plan("PLN_pro", 500_000, "NGN")))
        .with(
            "api.paystack.co/customer",
            ok(json!({ "customer_code": "CUS_ada", "email": "ada@example.com" })),
        )
        .with("api.paystack.co/transaction/initialize", |request: &client::Request| {
            ok(json!({
                "authorization_url": "https://checkout.paystack.com/abc",
                "access_code": "abc",
                "reference": request.data()["reference"],
            }))
        })
        .with(
            "api.paystack.co/subscription/SUB_abc",
            ok(subscription("SUB_abc", "active", "CUS_ada", "PLN_pro")),
        )
}

async fn deliver(app: &Application, body: &str) {
    app.post(WEBHOOK)
        .header("paystack-signature", sign(body))
        .body(body.to_owned())
        .await
        .assert_ok();
}

#[laravel::test(app = create)]
async fn checkout_stores_an_incomplete_subscription_that_the_webhook_activates(app: Application) {
    let http = paystack_checkout();
    let paystack = app.resolve::<Paystack>().await;
    let user = ada();

    let checkout = user
        .billing()
        .subscribe("default", "PLN_pro")
        .checkout(&paystack, "https://shop.example.com/billing")
        .await
        .unwrap();

    assert_eq!(checkout.authorization_url, "https://checkout.paystack.com/abc");
    http.assert_sent(|request| {
        request.url().ends_with("/transaction/initialize")
            && request.data()["plan"] == "PLN_pro"
            && request.data()["amount"] == "500000"
            && request.data()["email"] == "ada@example.com"
    });

    let pending = user.billing().subscription("default").await.unwrap().unwrap();
    assert_eq!(pending.status, INCOMPLETE);
    assert!(!user.billing().subscribed("default").await.unwrap());

    // Paystack creates the subscription after the first payment.
    deliver(
        &app,
        &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_abc" } }).to_string(),
    )
    .await;

    let active = user.billing().subscription("default").await.unwrap().unwrap();
    assert_eq!(active.id, pending.id);
    assert_eq!(active.subscription_code.as_deref(), Some("SUB_abc"));
    assert!(active.valid());
    assert!(user.billing().subscribed("default").await.unwrap());
    assert!(user.billing().subscribed_to_plan("default", "PLN_pro").await.unwrap());
    assert!(!user.billing().subscribed_to_plan("default", "PLN_other").await.unwrap());
    assert_eq!(active.price().unwrap().to_string(), "NGN 5000.00");
}

#[laravel::test(app = create)]
async fn the_email_token_is_encrypted_at_rest(app: Application) {
    let _http = paystack_checkout();
    let paystack = app.resolve::<Paystack>().await;
    let user = ada();

    user.billing()
        .subscribe("default", "PLN_pro")
        .checkout(&paystack, "https://shop.example.com")
        .await
        .unwrap();
    deliver(
        &app,
        &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_abc" } }).to_string(),
    )
    .await;

    let raw: Option<String> = laravel::db::table("paystack_subscriptions")
        .value("email_token")
        .await
        .unwrap();
    let raw = raw.unwrap();
    assert!(!raw.contains("tok_secret_123"));

    let stored = user.billing().subscription("default").await.unwrap().unwrap();
    assert_eq!(
        stored.email_token.as_deref().map(String::as_str),
        Some("tok_secret_123")
    );
    assert!(!format!("{stored:?}").contains("tok_secret_123"));
    assert!(!serde_json::to_string(&stored).unwrap().contains("tok_secret_123"));
}

#[laravel::test(app = create)]
async fn a_second_subscription_with_the_same_name_is_refused(app: Application) {
    let http = paystack_checkout();
    let paystack = app.resolve::<Paystack>().await;
    let user = ada();

    user.billing()
        .subscribe("default", "PLN_pro")
        .checkout(&paystack, "https://shop.example.com")
        .await
        .unwrap();
    deliver(
        &app,
        &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_abc" } }).to_string(),
    )
    .await;

    let again = user
        .billing()
        .subscribe("default", "PLN_pro")
        .checkout(&paystack, "https://shop.example.com")
        .await;

    assert!(matches!(again, Err(BillingError::AlreadySubscribed(_))));
    http.assert_sent_count(4);
}

#[laravel::test(app = create)]
async fn the_customer_is_created_once(app: Application) {
    let http = paystack_checkout();
    let paystack = app.resolve::<Paystack>().await;
    let user = ada();

    let first = user.billing().customer(&paystack).await.unwrap();
    let second = user.billing().customer(&paystack).await.unwrap();

    assert_eq!(first.id, second.id);
    assert_eq!(first.customer_code, "CUS_ada");
    http.assert_sent_count(1);
}

#[laravel::test(app = create)]
async fn cancelling_keeps_access_until_the_period_ends(app: Application) {
    let checkout = paystack_checkout();
    let paystack = app.resolve::<Paystack>().await;
    let user = ada();
    user.billing()
        .subscribe("default", "PLN_pro")
        .checkout(&paystack, "https://shop.example.com")
        .await
        .unwrap();
    deliver(
        &app,
        &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_abc" } }).to_string(),
    )
    .await;
    drop(checkout);

    let http = client::fake()
        .with(
            "api.paystack.co/subscription/disable",
            json!({ "status": true, "message": "Subscription disabled successfully" }),
        )
        .with(
            "api.paystack.co/subscription/SUB_abc",
            ok(subscription("SUB_abc", "non-renewing", "CUS_ada", "PLN_pro")),
        );

    let mut stored = user.billing().subscription("default").await.unwrap().unwrap();
    stored.cancel(&paystack).await.unwrap();

    http.assert_sent(|request| request.data()["code"] == "SUB_abc" && request.data()["token"] == "tok_secret_123");
    assert!(stored.on_grace_period());
    assert!(user.billing().subscribed("default").await.unwrap());

    // At the end of the period Paystack disables it.
    drop(http);
    let _http = client::fake().with(
        "api.paystack.co/subscription/SUB_abc",
        ok(subscription("SUB_abc", "cancelled", "CUS_ada", "PLN_pro")),
    );
    deliver(
        &app,
        &json!({ "event": "subscription.disable", "data": { "subscription_code": "SUB_abc" } }).to_string(),
    )
    .await;

    assert!(!user.billing().subscribed("default").await.unwrap());
}

#[laravel::test(app = create)]
async fn an_incomplete_subscription_cant_be_cancelled(app: Application) {
    let _http = paystack_checkout();
    let paystack = app.resolve::<Paystack>().await;
    let user = ada();
    user.billing()
        .subscribe("default", "PLN_pro")
        .checkout(&paystack, "https://shop.example.com")
        .await
        .unwrap();

    let mut pending = user.billing().subscription("default").await.unwrap().unwrap();

    assert!(matches!(pending.cancel(&paystack).await, Err(BillingError::Incomplete)));
}

#[laravel::test(app = create)]
async fn subscriptions_for_unknown_customers_are_ignored(app: Application) {
    let _http = client::fake().with(
        "api.paystack.co/subscription/SUB_zzz",
        ok(subscription("SUB_zzz", "active", "CUS_stranger", "PLN_pro")),
    );

    deliver(
        &app,
        &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_zzz" } }).to_string(),
    )
    .await;

    assert_eq!(PaystackSubscription::query().count().await.unwrap(), 0);
}

#[laravel::test(app = create)]
async fn dashboard_subscriptions_for_known_customers_are_stored(app: Application) {
    let http = paystack_checkout();
    let paystack = app.resolve::<Paystack>().await;
    let user = ada();
    user.billing().customer(&paystack).await.unwrap();
    drop(http);

    let _http = client::fake().with(
        "api.paystack.co/subscription/SUB_dash",
        ok(subscription("SUB_dash", "active", "CUS_ada", "PLN_pro")),
    );
    deliver(
        &app,
        &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_dash" } }).to_string(),
    )
    .await;

    assert!(user.billing().subscribed("default").await.unwrap());
    assert_eq!(PaystackCustomer::query().count().await.unwrap(), 1);
}

#[laravel::test(app = create)]
async fn another_users_subscription_never_counts(app: Application) {
    let _http = paystack_checkout();
    let paystack = app.resolve::<Paystack>().await;
    ada()
        .billing()
        .subscribe("default", "PLN_pro")
        .checkout(&paystack, "https://shop.example.com")
        .await
        .unwrap();
    deliver(
        &app,
        &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_abc" } }).to_string(),
    )
    .await;

    let grace = User {
        id: 2,
        email: "grace@example.com".into(),
    };

    assert!(!grace.billing().subscribed("default").await.unwrap());
}

#[laravel::test(app = create)]
async fn resubscribing_links_the_new_checkout_and_keeps_the_old_record(app: Application) {
    let paystack = app.resolve::<Paystack>().await;
    let user = ada();

    {
        let _http = paystack_checkout();
        user.billing()
            .subscribe("default", "PLN_pro")
            .checkout(&paystack, "https://shop.example.com")
            .await
            .unwrap();
        deliver(
            &app,
            &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_abc" } }).to_string(),
        )
        .await;
    }
    {
        let _http = client::fake().with(
            "api.paystack.co/subscription/SUB_abc",
            ok(subscription("SUB_abc", "cancelled", "CUS_ada", "PLN_pro")),
        );
        deliver(
            &app,
            &json!({ "event": "subscription.disable", "data": { "subscription_code": "SUB_abc" } }).to_string(),
        )
        .await;
    }

    let _http = paystack_checkout().with(
        "api.paystack.co/subscription/SUB_new",
        ok(subscription("SUB_new", "active", "CUS_ada", "PLN_pro")),
    );
    user.billing()
        .subscribe("default", "PLN_pro")
        .checkout(&paystack, "https://shop.example.com")
        .await
        .unwrap();
    deliver(
        &app,
        &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_new" } }).to_string(),
    )
    .await;

    let all = user.billing().subscriptions().await.unwrap();
    let codes: Vec<_> = all
        .iter()
        .map(|subscription| subscription.subscription_code.clone().unwrap_or_default())
        .collect();
    assert_eq!(codes, ["SUB_new", "SUB_abc"]);
    assert!(user.billing().subscribed("default").await.unwrap());
}

#[laravel::test(app = create)]
async fn a_new_dashboard_subscription_never_overwrites_an_old_one(app: Application) {
    let paystack = app.resolve::<Paystack>().await;
    let user = ada();

    {
        let _http = paystack_checkout();
        user.billing()
            .subscribe("default", "PLN_pro")
            .checkout(&paystack, "https://shop.example.com")
            .await
            .unwrap();
        deliver(
            &app,
            &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_abc" } }).to_string(),
        )
        .await;
    }

    let _http = client::fake().with(
        "api.paystack.co/subscription/SUB_dash",
        ok(subscription("SUB_dash", "active", "CUS_ada", "PLN_pro")),
    );
    deliver(
        &app,
        &json!({ "event": "subscription.create", "data": { "subscription_code": "SUB_dash" } }).to_string(),
    )
    .await;

    let codes: Vec<_> = user
        .billing()
        .subscriptions()
        .await
        .unwrap()
        .into_iter()
        .map(|subscription| subscription.subscription_code.unwrap_or_default())
        .collect();
    assert_eq!(codes, ["SUB_dash", "SUB_abc"]);
}
