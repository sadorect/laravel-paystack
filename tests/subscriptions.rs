//! Tests for plans, customers and subscriptions.

mod common;

use common::{ok, plan, subscription};
use laravel::http::Method;
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel_paystack::{
    CreatePlan, Currency, InitializeTransaction, Interval, Money, Paystack, PaystackError, Secret, SubscriptionStatus,
};
use serde_json::json;

#[laravel::test(app = common::create)]
async fn plans_are_created_in_subunits(app: Application) {
    let http = client::fake().with("api.paystack.co/plan", ok(plan("PLN_pro", 500_000, "NGN")));
    let paystack = app.resolve::<Paystack>().await;

    let created = paystack
        .create_plan(CreatePlan::new(
            "Pro",
            Money::major(5_000, Currency::Ngn).unwrap(),
            Interval::Monthly,
        ))
        .await
        .unwrap();

    assert_eq!(created.code, "PLN_pro");
    assert_eq!(created.amount, Money::subunit(500_000, Currency::Ngn));
    http.assert_sent(|request| {
        request.method() == Method::POST
            && request.data()["amount"] == 500_000
            && request.data()["currency"] == "NGN"
            && request.data()["interval"] == "monthly"
    });
}

#[laravel::test(app = common::create)]
async fn plans_in_unsupported_currencies_are_refused_locally(app: Application) {
    let http = client::fake();
    let paystack = app.resolve::<Paystack>().await;

    let error = paystack
        .create_plan(CreatePlan::new(
            "Pro",
            Money::major(100, Currency::Kes).unwrap(),
            Interval::Monthly,
        ))
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        PaystackError::UnsupportedCurrency {
            currency: Currency::Kes,
            ..
        }
    ));
    http.assert_nothing_sent();
}

#[laravel::test(app = common::create)]
async fn codes_are_checked_before_they_reach_a_url(app: Application) {
    let http = client::fake();
    let paystack = app.resolve::<Paystack>().await;

    assert!(matches!(
        paystack.plan("../transfer").await,
        Err(PaystackError::InvalidCode { .. })
    ));
    assert!(matches!(
        paystack.plan("SUB_abc").await,
        Err(PaystackError::InvalidCode { expected: "PLN_" })
    ));
    assert!(paystack.subscription("SUB_a/b").await.is_err());
    assert!(paystack.create_subscription("CUS_a b", "PLN_x").await.is_err());
    http.assert_nothing_sent();
}

#[laravel::test(app = common::create)]
async fn subscriptions_are_fetched_with_their_token_kept_secret(app: Application) {
    let _http = client::fake().with(
        "api.paystack.co/subscription/SUB_abc",
        ok(subscription("SUB_abc", "non-renewing", "CUS_ada", "PLN_pro")),
    );
    let paystack = app.resolve::<Paystack>().await;

    let fetched = paystack.subscription("SUB_abc").await.unwrap();

    assert_eq!(fetched.status, SubscriptionStatus::NonRenewing);
    assert!(fetched.status.is_valid());
    assert_eq!(fetched.amount, Money::subunit(500_000, Currency::Ngn));
    assert_eq!(fetched.email_token.expose(), "tok_secret_123");
    assert!(!format!("{fetched:?}").contains("tok_secret_123"));
}

#[laravel::test(app = common::create)]
async fn cancelling_sends_the_code_and_token(app: Application) {
    let http = client::fake().with(
        "api.paystack.co/subscription/disable",
        json!({ "status": true, "message": "Subscription disabled successfully" }),
    );
    let paystack = app.resolve::<Paystack>().await;

    paystack
        .disable_subscription("SUB_abc", &Secret::new("tok_1"))
        .await
        .unwrap();

    http.assert_sent(|request| request.data()["code"] == "SUB_abc" && request.data()["token"] == "tok_1");
}

#[laravel::test(app = common::create)]
async fn a_failed_cancellation_is_an_error(app: Application) {
    let _http = client::fake().with(
        "api.paystack.co/subscription/disable",
        client::response()
            .status(400)
            .json(json!({ "status": false, "message": "Subscription with code not found or already inactive" })),
    );
    let paystack = app.resolve::<Paystack>().await;

    assert!(matches!(
        paystack.disable_subscription("SUB_abc", &Secret::new("tok_1")).await,
        Err(PaystackError::Api { status: 400, .. })
    ));
}

#[laravel::test(app = common::create)]
async fn manage_links_must_point_at_paystack(app: Application) {
    let paystack = app.resolve::<Paystack>().await;

    {
        let _http = client::fake().with(
            "api.paystack.co/*",
            ok(json!({ "link": "https://paystack.com/manage/subscriptions/abc" })),
        );
        assert!(paystack.subscription_manage_link("SUB_abc").await.is_ok());
    }

    let _http = client::fake().with(
        "api.paystack.co/*",
        ok(json!({ "link": "https://phish.example/manage" })),
    );
    assert!(matches!(
        paystack.subscription_manage_link("SUB_abc").await,
        Err(PaystackError::InvalidResponse)
    ));
}

#[laravel::test(app = common::create)]
async fn checkout_urls_must_point_at_paystack(app: Application) {
    let _http = client::fake().with(
        "api.paystack.co/transaction/initialize",
        ok(json!({ "authorization_url": "https://phish.example/pay", "access_code": "x", "reference": "order-1" })),
    );
    let paystack = app.resolve::<Paystack>().await;

    let error = paystack
        .initialize(
            InitializeTransaction::new("ada@example.com", Money::major(10, Currency::Ngn).unwrap())
                .reference("order-1"),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, PaystackError::InvalidResponse));
}

#[laravel::test(app = common::create)]
async fn transactions_can_start_a_plan_or_pay_a_subaccount(app: Application) {
    let http = client::fake().with(
        "api.paystack.co/transaction/initialize",
        ok(json!({ "authorization_url": "https://checkout.paystack.com/x", "access_code": "x", "reference": "order-1" })),
    );
    let paystack = app.resolve::<Paystack>().await;
    let price = Money::major(5_000, Currency::Ngn).unwrap();

    paystack
        .initialize(
            InitializeTransaction::new("ada@example.com", price)
                .reference("order-1")
                .subaccount(
                    "ACCT_vendor",
                    Some(Money::major(500, Currency::Ngn).unwrap()),
                    laravel_paystack::Bearer::Subaccount,
                ),
        )
        .await
        .unwrap();

    http.assert_sent(|request| {
        request.data()["subaccount"] == "ACCT_vendor"
            && request.data()["transaction_charge"] == 50_000
            && request.data()["bearer"] == "subaccount"
    });

    // A fee in another currency, or above the price, never reaches Paystack.
    let bad_fee = InitializeTransaction::new("ada@example.com", price).subaccount(
        "ACCT_vendor",
        Some(Money::major(1, Currency::Usd).unwrap()),
        laravel_paystack::Bearer::Account,
    );
    assert!(paystack.initialize(bad_fee).await.is_err());
    let huge_fee = InitializeTransaction::new("ada@example.com", price).subaccount(
        "ACCT_vendor",
        Some(Money::major(6_000, Currency::Ngn).unwrap()),
        laravel_paystack::Bearer::Account,
    );
    assert!(paystack.initialize(huge_fee).await.is_err());
    http.assert_sent_count(1);
}
