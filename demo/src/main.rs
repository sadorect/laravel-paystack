//! A small Laravel Rust app for trying laravel-paystack end to end.
//!
//! See `TESTING.md` in the repository root. In short:
//!
//! ```shell
//! cp .env.example .env && cargo run -- key:generate
//! cargo run -- migrate
//! cargo run            # http://localhost:8000
//! ngrok http 8000      # then set APP_URL and the dashboard URLs to the ngrok address
//! ```

use std::process::ExitCode;

use laravel::Application;
use laravel::event::Event;
use laravel::model::{create, model, update};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::view::Html;
use laravel_paystack::{
    Billable, ChargeSucceeded, CreateRecipient, Currency, InitializeTransaction, InitiateTransfer, Money, Paystack,
    PaystackServiceProvider, RecipientType, RefundUpdated, SubscriptionChanged, TransferSettled, WebhookReceived,
};
use subtle::ConstantTimeEq;

laravel::db::migrations!(fn migrations = "database/migrations");

fn main() -> ExitCode {
    Application::configure()
        .with_migrations(migrations())
        .with_providers(|providers| {
            providers.add(PaystackServiceProvider);
        })
        .with_middleware(|middleware, _| {
            // ngrok forwards from this machine, so trust it for the client's address and https.
            middleware.trust_proxies(["127.0.0.1", "::1"]);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", home);
                route.post("/pay", pay);
                route.get("/paystack/callback", callback);
                route.post("/subscribe", subscribe);
                route.post("/subscription/cancel", cancel_subscription);
                route.post("/transfer", transfer);
            });
        })
        .with_events(|events, _| {
            events.listen(log_webhook);
            events.listen(fulfil_order);
            events.listen(log_subscription);
            events.listen(log_transfer);
            events.listen(log_refund);
        })
        .run()
}

#[model]
pub struct Order {
    pub id: i64,
    pub reference: String,
    pub email: String,
    pub amount: i64,
    pub currency: String,
    pub status: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Order {
    fn price(&self) -> laravel::Result<Money> {
        let currency: Currency = self.currency.parse().map_err(|_| laravel::abort(500))?;
        Ok(Money::subunit(
            u64::try_from(self.amount).map_err(|_| laravel::abort(500))?,
            currency,
        ))
    }
}

#[model]
pub struct WebhookLog {
    pub id: i64,
    pub event: String,
    pub summary: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// The demo has one customer, identified by the email typed into the form.
struct DemoCustomer {
    email: String,
}

impl Billable for DemoCustomer {
    const BILLABLE_TYPE: &'static str = "demo";

    fn billable_id(&self) -> i64 {
        1
    }

    fn billing_email(&self) -> String {
        self.email.clone()
    }
}

// Pages

/// `GET /`: the buttons, and what has happened so far.
pub async fn home() -> laravel::Result<Html> {
    let orders = Order::query().order_by(Order::id.desc()).limit(10).get().await?;
    let logs = WebhookLog::query()
        .order_by(WebhookLog::id.desc())
        .limit(20)
        .get()
        .await?;
    let subscription = DemoCustomer { email: String::new() }
        .billing()
        .subscription("default")
        .await?;
    let csrf = laravel::session::csrf_field()?;
    let plan = env("DEMO_PLAN_CODE");

    let order_rows: String = orders
        .iter()
        .map(|order| {
            let price = order.price().map(|price| price.to_string()).unwrap_or_default();
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape(&order.reference),
                escape(&order.email),
                escape(&price),
                escape(&order.status)
            )
        })
        .collect();
    let log_rows: String = logs
        .iter()
        .map(|log| {
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape(&log.created_at.to_string()),
                escape(&log.event),
                escape(&log.summary)
            )
        })
        .collect();
    let subscription_state = match &subscription {
        Some(subscription) => format!(
            "<p>Subscription <code>{}</code>: <strong>{}</strong>, plan <code>{}</code>, next payment {}.</p>
             <form method=\"POST\" action=\"/subscription/cancel\">{csrf}<button>Cancel subscription</button></form>",
            escape(
                subscription
                    .subscription_code
                    .as_deref()
                    .unwrap_or("(waiting for Paystack)")
            ),
            escape(&subscription.status),
            escape(&subscription.plan_code),
            escape(subscription.next_payment_date.as_deref().unwrap_or("not set")),
        ),
        None => "<p>No subscription yet.</p>".to_owned(),
    };

    Ok(page(&format!(
        r#"<h1>laravel-paystack demo</h1>
<p class="note">Test mode only. Pay with card <code>4084 0840 8408 4081</code>, CVV <code>408</code>, any future expiry.</p>

<section>
  <h2>1. Pay</h2>
  <form method="POST" action="/pay">{csrf}
    <label>Email <input name="email" type="email" required value="ada@example.com"></label>
    <label>Amount (₦) <input name="amount" required value="100.00" inputmode="decimal"></label>
    <button>Pay with Paystack</button>
  </form>
</section>

<section>
  <h2>2. Subscribe</h2>
  {subscription_state}
  <form method="POST" action="/subscribe">{csrf}
    <label>Email <input name="email" type="email" required value="ada@example.com"></label>
    <label>Plan code <input name="plan" required value="{plan}" placeholder="PLN_..."></label>
    <button>Subscribe</button>
  </form>
</section>

<section>
  <h2>3. Transfer (admin)</h2>
  <p class="note">Needs <code>PAYSTACK_TRANSFERS_ENABLED=true</code> and your <code>DEMO_ADMIN_TOKEN</code>. In test mode use bank <code>057</code>, account <code>1000000001</code>.</p>
  <form method="POST" action="/transfer">{csrf}
    <label>Admin token <input name="token" type="password" required autocomplete="off"></label>
    <label>Bank code <input name="bank_code" required value="057"></label>
    <label>Account number <input name="account_number" required value="1000000001"></label>
    <label>Amount (₦) <input name="amount" required value="100.00" inputmode="decimal"></label>
    <button>Send transfer</button>
  </form>
</section>

<section>
  <h2>Orders</h2>
  <table><tr><th>Reference</th><th>Email</th><th>Amount</th><th>Status</th></tr>{order_rows}</table>
</section>

<section>
  <h2>Webhooks received</h2>
  <p class="note">Refresh after paying. Webhook URL: <code>{webhook}</code></p>
  <table><tr><th>When</th><th>Event</th><th>Summary</th></tr>{log_rows}</table>
</section>"#,
        plan = escape(&plan),
        webhook = escape(&format!("{}/api/paystack/webhook", env("APP_URL"))),
    )))
}

#[laravel::input]
pub struct PayForm {
    email: String,
    amount: String,
}

/// `POST /pay`: store an order and send the customer to Paystack.
pub async fn pay(paystack: Inject<Paystack>, request: Request) -> laravel::Result<Redirect> {
    let form: PayForm = request.parse()?;
    let price =
        Money::parse_major(&form.amount, Currency::Ngn).map_err(|error| laravel::abort_with(422, error.to_string()))?;
    let reference = format!("demo-{}", laravel::str::random(16).to_lowercase());

    // The order's price is stored before checkout. It's what the payment is checked against.
    create!(Order {
        reference: &reference,
        email: &form.email,
        amount: i64::try_from(price.subunits()).map_err(|_| laravel::abort(422))?,
        currency: price.currency().code(),
        status: "pending",
    })
    .await?;

    let started = paystack
        .initialize(
            InitializeTransaction::new(&form.email, price)
                .reference(&reference)
                .callback_url(format!("{}/paystack/callback", env("APP_URL"))),
        )
        .await?;

    Ok(Redirect::to(started.authorization_url))
}

#[laravel::query]
pub struct CallbackQuery {
    reference: String,
}

/// `GET /paystack/callback`: the customer is back from checkout. Verify before trusting it.
pub async fn callback(paystack: Inject<Paystack>, Query(query): Query<CallbackQuery>) -> laravel::Result<Html> {
    let Some(mut order) = Order::first_where(Order::reference.eq(&query.reference)).await? else {
        return Ok(page("<h1>Unknown order</h1><p><a href=\"/\">Back</a></p>"));
    };

    let message = match paystack.verify_payment(&order.reference, order.price()?).await {
        Ok(transaction) => {
            update!(order { status: "paid" }).await?;
            format!(
                "<h1>Paid</h1><p>{} received for {}.</p>",
                escape(&transaction.amount.to_string()),
                escape(&order.reference)
            )
        }
        Err(error) => format!("<h1>Not paid</h1><p>{}</p>", escape(&error.to_string())),
    };

    Ok(page(&format!("{message}<p><a href=\"/\">Back</a></p>")))
}

#[laravel::input]
pub struct SubscribeForm {
    email: String,
    plan: String,
}

/// `POST /subscribe`: start a subscription checkout.
pub async fn subscribe(paystack: Inject<Paystack>, request: Request) -> laravel::Result<Response> {
    let form: SubscribeForm = request.parse()?;
    let customer = DemoCustomer { email: form.email };

    match customer
        .billing()
        .subscribe("default", &form.plan)
        .checkout(&paystack, &format!("{}/", env("APP_URL")))
        .await
    {
        Ok(checkout) => Ok(Redirect::to(checkout.authorization_url).into_response()),
        Err(error) => Ok(page(&format!(
            "<h1>Couldn't subscribe</h1><p>{}</p><p><a href=\"/\">Back</a></p>",
            escape(&error.to_string())
        ))
        .into_response()),
    }
}

/// `POST /subscription/cancel`: cancel the demo subscription.
pub async fn cancel_subscription(paystack: Inject<Paystack>) -> laravel::Result<Redirect> {
    if let Some(mut subscription) = (DemoCustomer { email: String::new() })
        .billing()
        .subscription("default")
        .await?
    {
        subscription
            .cancel(&paystack)
            .await
            .map_err(|error| laravel::abort_with(422, error.to_string()))?;
    }

    Ok(Redirect::to("/"))
}

#[laravel::input]
pub struct TransferForm {
    token: String,
    bank_code: String,
    account_number: String,
    amount: String,
}

/// `POST /transfer`: send a small transfer. Protected by `DEMO_ADMIN_TOKEN`, because this page is
/// public once it's behind ngrok.
pub async fn transfer(paystack: Inject<Paystack>, request: Request) -> laravel::Result<Html> {
    let form: TransferForm = request.parse()?;

    let expected = env("DEMO_ADMIN_TOKEN");
    if expected.len() < 24 || !bool::from(expected.as_bytes().ct_eq(form.token.as_bytes())) {
        tracing::warn!(ip = %request.ip(), "Rejected a demo transfer with a wrong admin token");
        return Err(laravel::abort(403));
    }

    let result: Result<String, laravel_paystack::PaystackError> = async {
        let amount = Money::parse_major(&form.amount, Currency::Ngn)?;
        // Refuse a disabled or over-limit transfer before it uses Paystack's account lookups.
        paystack.check_transfer(amount)?;
        let account = paystack.resolve_account(&form.account_number, &form.bank_code).await?;
        let recipient = paystack
            .create_recipient(CreateRecipient::new(
                RecipientType::Nuban,
                &account.account_name,
                &form.account_number,
                &form.bank_code,
                Currency::Ngn,
            ))
            .await?;
        let reference = format!("demo-payout-{}", laravel::str::random(12).to_lowercase());
        let sent = paystack
            .transfer(InitiateTransfer::new(&recipient.code, amount, &reference).reason("laravel-paystack demo"))
            .await?;

        Ok(format!(
            "Sent {} to {} ({}). Status: {:?}. Reference: {}.",
            sent.amount, account.account_name, account.account_number, sent.status, sent.reference
        ))
    }
    .await;

    let body = match result {
        Ok(message) => format!("<h1>Transfer started</h1><p>{}</p>", escape(&message)),
        Err(error) => format!("<h1>Transfer refused</h1><p>{}</p>", escape(&error.to_string())),
    };

    Ok(page(&format!("{body}<p><a href=\"/\">Back</a></p>")))
}

// Listeners

async fn log(event: &str, summary: String) -> laravel::Result<()> {
    create!(WebhookLog { event, summary }).await?;
    Ok(())
}

/// Every verified webhook. Only the event name is logged, not the customer's details.
async fn log_webhook(event: Event<WebhookReceived>) -> laravel::Result<()> {
    let signed_with = event.key_id.clone().unwrap_or_else(|| "legacy signature".into());
    log(&event.event, format!("verified ({signed_with})")).await
}

/// A confirmed payment: mark the order paid, if the amount matches the order's own price.
async fn fulfil_order(event: Event<ChargeSucceeded>) -> laravel::Result<()> {
    let transaction = &event.transaction;
    let Some(mut order) = Order::first_where(Order::reference.eq(&transaction.reference)).await? else {
        return log(
            "ChargeSucceeded",
            format!("{} for an order this demo doesn't know", transaction.amount),
        )
        .await;
    };

    match transaction.ensure_paid(order.price()?) {
        Ok(()) => {
            update!(order { status: "paid" }).await?;
            log(
                "ChargeSucceeded",
                format!("{} paid {}", order.reference, transaction.amount),
            )
            .await
        }
        Err(error) => log("ChargeSucceeded", format!("refused: {error}")).await,
    }
}

async fn log_subscription(event: Event<SubscriptionChanged>) -> laravel::Result<()> {
    log(
        "SubscriptionChanged",
        format!("{} is {} ({})", event.code, event.status, event.event),
    )
    .await
}

async fn log_transfer(event: Event<TransferSettled>) -> laravel::Result<()> {
    log(
        "TransferSettled",
        format!(
            "{} {}: {:?}",
            event.transfer.reference, event.transfer.amount, event.transfer.status
        ),
    )
    .await
}

async fn log_refund(event: Event<RefundUpdated>) -> laravel::Result<()> {
    log(
        "RefundUpdated",
        format!("{} {:?}", event.refund.amount, event.refund.status),
    )
    .await
}

// Helpers

fn env(key: &str) -> String {
    std::env::var(key).unwrap_or_default().trim_end_matches('/').to_owned()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn page(body: &str) -> Html {
    Html::raw(format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>laravel-paystack demo</title>
<style>
  body {{ font-family: system-ui, sans-serif; max-width: 52rem; margin: 2rem auto; padding: 0 1rem; color: #1b1b1b; line-height: 1.5; }}
  section {{ border: 1px solid #e3e3e3; border-radius: 10px; padding: 1rem 1.25rem; margin: 1rem 0; }}
  form {{ display: flex; flex-wrap: wrap; gap: .75rem; align-items: end; }}
  label {{ display: flex; flex-direction: column; font-size: .85rem; flex: 1 1 12rem; }}
  input {{ padding: .5rem; border: 1px solid #ccc; border-radius: 6px; font-size: 1rem; }}
  button {{ padding: .6rem 1rem; border: 0; border-radius: 6px; background: #011b33; color: #fff; font-size: 1rem; cursor: pointer; }}
  table {{ width: 100%; border-collapse: collapse; font-size: .9rem; display: block; overflow-x: auto; }}
  th, td {{ text-align: left; padding: .4rem; border-bottom: 1px solid #eee; white-space: nowrap; }}
  .note {{ color: #555; font-size: .9rem; }}
  code {{ background: #f4f4f4; padding: 0 .25rem; border-radius: 4px; }}
</style>
</head>
<body>
{body}
</body>
</html>"#
    ))
}
