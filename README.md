# laravel-paystack

Paystack payments and signed webhooks for [Laravel Rust](https://github.com/laravel/rust-framework).

- **Payments:** start a transaction, send the customer to checkout, and verify the payment on your server.
- **Subscriptions:** plans and recurring billing, with a Cashier-style `user.billing().subscribe(..)` API backed by your database.
- **Transfers:** pay out to bank accounts and mobile money, with limits and an approval route that only lets through transfers your app started.
- **Split payments and refunds:** share payments with subaccounts, and refund in full or in part.
- **Webhooks:** a ready-made route that checks Paystack's signature, ignores replays, and turns events into Laravel events.
- **Money:** a typed `Money` amount in NGN, GHS, KES, ZAR or USD, so kobo and naira can't be mixed up.
- **Secrets:** keys never appear in logs, errors or debug output.

> Status: 0.2, in development and not yet on crates.io.

## Installation

```shell
cargo add laravel-paystack
```

Register the provider in `src/app.rs`:

```rust
use laravel::Application;

Application::configure()
    .with_providers(|providers| {
        providers.add(laravel_paystack::PaystackServiceProvider);
    })
```

Add your keys to `.env`:

```dotenv
PAYSTACK_SECRET_KEY=sk_test_...
PAYSTACK_WEBHOOK_SECRET=whsec_...
```

Then set your webhook URL in the Paystack dashboard to `https://your-app.com/api/paystack/webhook`.

## Taking a payment

Start a transaction and redirect the customer to Paystack's checkout:

```rust
use laravel::prelude::*;
use laravel_paystack::{Currency, InitializeTransaction, Money, Paystack};

pub async fn checkout(paystack: Inject<Paystack>, order: Order) -> laravel::Result<Redirect> {
    let started = paystack
        .initialize(
            InitializeTransaction::new(&order.email, Money::major(order.naira, Currency::Ngn)?)
                .reference(&order.reference)
                .callback_url(route!(payment_callback)?),
        )
        .await?;

    Ok(redirect(started.authorization_url))
}
```

When the customer comes back, **don't trust the redirect**. Verify the payment with Paystack, against the price your own database holds:

```rust
pub async fn payment_callback(paystack: Inject<Paystack>, order: Order) -> laravel::Result<Redirect> {
    paystack.verify_payment(&order.reference, order.total()).await?;
    order.mark_paid().await?;

    Ok(redirect("/thanks"))
}
```

`verify_payment` fails unless Paystack reports the transaction as `success` **and** the amount and currency match exactly.

## Subscriptions

### Plans and the API

```rust
use laravel_paystack::{CreatePlan, Currency, Interval, Money};

let plan = paystack
    .create_plan(CreatePlan::new("Pro", Money::major(5_000, Currency::Ngn)?, Interval::Monthly))
    .await?;
```

To subscribe a new customer, start a checkout with the plan. Paystack charges the first payment and creates the subscription:

```rust
paystack.initialize(InitializeTransaction::new(&email, plan.amount).plan(&plan.code)).await?;
```

`Paystack` also has `subscription`, `create_subscription` (for customers with a saved card), `disable_subscription`, `enable_subscription` and `subscription_manage_link`.

### Cashier-style billing

Turn on the `billable` feature to store customers and subscriptions in your database:

```toml
laravel-paystack = { version = "0.2", features = ["billable"] }
```

`billable` uses your application's database, so your own `laravel-rust` dependency needs a driver feature such as `database-postgres`, `database-mysql` or `database-sqlite`. Without one, `laravel-rust-database` doesn't compile.

The provider registers two migrations (`paystack_customers` and `paystack_subscriptions`), so run `migrate`. Then implement `Billable` for your user model:

```rust
use laravel_paystack::Billable;

impl Billable for User {
    const BILLABLE_TYPE: &'static str = "users";

    fn billable_id(&self) -> i64 {
        self.id
    }

    fn billing_email(&self) -> String {
        self.email.clone()
    }
}
```

Send the user to checkout:

```rust
pub async fn subscribe(Authenticated(user): Authenticated<User>, paystack: Inject<Paystack>) -> laravel::Result<Redirect> {
    let checkout = user
        .billing()
        .subscribe("default", "PLN_pro")
        .checkout(&paystack, &route!(billing::index)?)
        .await?;

    Ok(redirect(checkout.authorization_url))
}
```

When they pay, Paystack creates the subscription and the webhook route stores it. From then on it stays in sync as it renews, fails or is cancelled:

```rust
if user.billing().subscribed("default").await? {
    // ...
}

let mut subscription = user.billing().subscription("default").await?.unwrap();

subscription.past_due();              // The last charge failed
subscription.on_grace_period();       // Cancelled, but paid until the period ends
subscription.cancel(&paystack).await?;
subscription.resume(&paystack).await?;
subscription.manage_link(&paystack).await?; // Paystack's page to change card
```

A second subscription with the same name is refused while the first is still valid, so a double click can't bill a customer twice. Each subscription's `email_token`, which can cancel it, is encrypted in the database.

## Transfers

Transfers send money out of your balance, so they're **off** until you turn them on:

```dotenv
PAYSTACK_TRANSFERS_ENABLED=true
PAYSTACK_TRANSFER_LIMITS="NGN 500000.00,GHS 20000.00"
```

With limits set, a transfer above its currency's limit, or in a currency that isn't listed, is refused before it reaches Paystack. `transfer` checks this itself, and `check_transfer` runs the same check on its own, so you can refuse a payout before looking up the account or creating the recipient.

```rust
use laravel_paystack::{CreateRecipient, InitiateTransfer, RecipientType};

let amount = Money::major(25_000, Currency::Ngn)?;

// Refuse a disabled or over-limit payout before calling Paystack at all.
paystack.check_transfer(amount)?;

// Check the account name with the bank.
let account = paystack.resolve_account("0001234567", "058").await?;

let recipient = paystack
    .create_recipient(CreateRecipient::new(RecipientType::Nuban, &account.account_name, "0001234567", "058", Currency::Ngn))
    .await?;

let transfer = paystack
    .transfer(InitiateTransfer::new(&recipient.code, amount, "payout-1042"))
    .await?;
```

The reference is required. Paystack refuses a second transfer with the same reference, so retrying a request can never pay twice. If your business uses OTPs, finish with `paystack.finalize_transfer(&transfer.code, otp)`.

### Transfer approval

Set `PAYSTACK_TRANSFER_APPROVAL=true` and enter `https://your-app.com/api/paystack/transfer-approval` as the transfer approval URL in your Paystack dashboard. Paystack then asks your app before sending each transfer, and the route approves only transfers that this app started, with the same amount, currency and recipient. If your secret key ever leaks, it can't be used to send money anywhere else through the API.

The approval route checks a record kept in your cache for 7 days, so use a persistent cache store such as Redis or the database.

> Paystack doesn't publish the approval request's exact format. The route accepts a single transfer or a `transfers` list with `reference` and `amount`, and rejects anything else. Test it with a small live transfer before you rely on it.

## Split payments

Create a subaccount for each partner, then send a payment to it, or share payments with a saved split:

```rust
use laravel_paystack::{Bearer, CreateSplit, CreateSubaccount, Percentage, SplitShares};

let vendor = paystack
    .create_subaccount(CreateSubaccount::new("Ada's Shop", "058", "0001234567", Percentage::whole(10)?))
    .await?;

// Send this payment to the vendor, keeping a ₦500 fee.
InitializeTransaction::new(&email, price).subaccount(&vendor.code, Some(Money::major(500, Currency::Ngn)?), Bearer::Subaccount);

// Or split every payment 60/30, keeping the remaining 10%.
let split = paystack
    .create_split(CreateSplit::new(
        "Marketplace",
        Currency::Ngn,
        SplitShares::Percentage(vec![(a.code, Percentage::whole(60)?), (b.code, Percentage::whole(30)?)]),
    ))
    .await?;

InitializeTransaction::new(&email, price).split_code(&split.code);
```

Percentages are exact (`Percentage` holds basis points), shares that add up to more than 100% are refused, and flat shares must be in the split's currency.

## Refunds

```rust
use laravel_paystack::CreateRefund;

paystack.refund(CreateRefund::full("order-1042")).await?;
paystack.refund(CreateRefund::partial("order-1042", Money::major(1_000, Currency::Ngn)?)).await?;
```

The transaction is checked first: it must be paid, and a refund can't be in another currency or more than was paid.

## Currencies

| | NGN | GHS | KES | ZAR | USD |
| --- | --- | --- | --- | --- | --- |
| Payments and refunds | ✓ | ✓ | ✓ | ✓ | ✓ |
| Plans and subscriptions | ✓ | ✓ | | ✓ | ✓ |
| Split payments | ✓ | ✓ | | ✓ | ✓ |
| Transfers | ✓ | ✓ | ✓ | ✓ | |

These follow Paystack's API reference. Requests in a currency Paystack doesn't accept for that feature fail locally with `PaystackError::UnsupportedCurrency`.

## Money

Paystack works in subunits: kobo, pesewas and cents. `Money` always carries its unit and currency:

```rust
use laravel_paystack::{Currency, Money};

let price = Money::major(5_000, Currency::Ngn)?;               // ₦5,000
let same = Money::subunit(500_000, Currency::Ngn);              // 500,000 kobo
let typed = Money::parse_major("5000.00", Currency::Ngn)?;      // From a form, no floats

assert_eq!(price, same);
assert!(price.checked_add(Money::major(1, Currency::Usd)?).is_err()); // Currencies can't mix
```

There's no `f64` anywhere, and arithmetic that would overflow returns an error.

## Webhooks

The provider registers `POST /api/paystack/webhook` in the `api` group, so CSRF protection doesn't apply and no session is started. For each request it:

1. Rejects bodies over `PAYSTACK_WEBHOOK_MAX_BYTES`, and, if you set `PAYSTACK_WEBHOOK_ALLOWED_IPS`, any other source address.
2. Verifies the signature on the raw body, in constant time, and answers `401` if it fails.
3. Remembers the event in your cache, so a replayed or retried webhook is acknowledged but not processed twice.
4. Dispatches `WebhookReceived` for every event.
5. For `charge.success`, confirms the transaction with Paystack's verify endpoint and dispatches `ChargeSucceeded` only if the status, amount, currency and id all match.

If a listener fails, the event is forgotten and the route answers with an error, so Paystack retries it.

The route also dispatches typed events, each confirmed with Paystack's API first:

| Event | When | Confirmed by |
| --- | --- | --- |
| `ChargeSucceeded` | `charge.success` | The verify endpoint: status, amount, currency and id must match |
| `SubscriptionChanged` | `subscription.*`, `invoice.*` and renewals | Fetching the subscription; its current state is used, so late or out-of-order webhooks can't roll it back |
| `TransferSettled` | `transfer.success`, `transfer.failed`, `transfer.reversed` | The transfer verify endpoint: status and amount must match |
| `RefundUpdated` | `refund.*` | The signature only |

Listen for the events like any other. Use a queued listener for slow work so Paystack gets its `200` quickly:

```rust
use laravel::event::{Event, listener};
use laravel_paystack::ChargeSucceeded;

#[listener(queued)]
pub async fn fulfil_order(event: Event<ChargeSucceeded>) -> laravel::Result<()> {
    let order = Order::find_by_reference(&event.transaction.reference).await?;

    // Always compare with your own price.
    event.transaction.ensure_paid(order.total())?;

    order.mark_paid().await
}
```

### Signatures

Paystack is moving from `X-Paystack-Signature` (keyed with your secret key, no timestamp) to `Paystack-Signature` (keyed with a separate `whsec_` signing secret, with a timestamp). This crate supports both:

- With `PAYSTACK_WEBHOOK_SECRET` set, it requires `Paystack-Signature`, rejects timestamps older than `PAYSTACK_WEBHOOK_TOLERANCE` (300 seconds), and accepts either signature while you rotate secrets. The legacy header is refused unless you set `PAYSTACK_WEBHOOK_ALLOW_LEGACY=true`.
- Without a signing secret, it accepts the legacy header, verified with your secret key.

Create a signing secret in the dashboard under **Developers > API configuration** and set it as soon as you can.

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `PAYSTACK_SECRET_KEY` | required | Your `sk_live_` or `sk_test_` key |
| `PAYSTACK_PUBLIC_KEY` | none | Your `pk_` key, for inline checkout |
| `PAYSTACK_WEBHOOK_SECRET` | none | Your `whsec_` signing secret |
| `PAYSTACK_WEBHOOK_ALLOW_LEGACY` | only without a signing secret | Accept `X-Paystack-Signature` |
| `PAYSTACK_WEBHOOK_PATH` | `/paystack/webhook` | Path inside the `api` group |
| `PAYSTACK_WEBHOOK_TOLERANCE` | `300` seconds | Allowed clock difference |
| `PAYSTACK_WEBHOOK_MAX_BYTES` | `262144` | Largest webhook body |
| `PAYSTACK_WEBHOOK_REPLAY_TTL` | `10080` minutes | How long events are remembered (at least 72 hours) |
| `PAYSTACK_WEBHOOK_ALLOWED_IPS` | none | Comma-separated allow list, such as Paystack's `52.31.139.75,52.49.173.169,52.214.14.220` |
| `PAYSTACK_VERIFY_CHARGES` | `true` | Confirm `charge.success` with the API |
| `PAYSTACK_TRANSFERS_ENABLED` | `false` | Allow sending money out |
| `PAYSTACK_TRANSFER_LIMITS` | none | Largest transfer per currency, such as `NGN 500000.00,GHS 20000.00` |
| `PAYSTACK_TRANSFER_APPROVAL` | `false` | Register the transfer approval route |
| `PAYSTACK_TRANSFER_APPROVAL_PATH` | `/paystack/transfer-approval` | Its path inside the `api` group |
| `PAYSTACK_TIMEOUT` | `15` seconds | API timeout |

The application refuses to start if the secret key isn't an `sk_` key, the signing secret isn't a `whsec_` secret, the replay window is shorter than Paystack's 72-hour retry period, or no signature could ever be verified.

Only set `PAYSTACK_WEBHOOK_ALLOWED_IPS` once your application sees real client addresses. Behind a load balancer, configure trusted proxies first, or every webhook will be refused.

Replay protection uses your default cache store. Use a shared store such as Redis or the database when you run more than one server.

## Testing

[TESTING.md](TESTING.md) walks through testing against Paystack's test mode: test keys, test cards, the runnable programs in `examples/` (`cargo run --example charge`, `subscription`, `refund`, `split`, `transfer`, `sign_webhook`), and the demo app in `demo/`, which you can expose with ngrok to receive real webhooks and transfer approvals.

In your own tests, use Laravel's HTTP fake for the API, and `signature::sign` to send signed webhooks:

```rust
use laravel_paystack::{Secret, signature};

let body = r#"{"event":"charge.success","data":{...}}"#;
let header = signature::sign(body.as_bytes(), &Secret::new("whsec_test"), "whk_test", laravel::now().timestamp().as_second());

app.post("/api/paystack/webhook").header("paystack-signature", header).body(body).await.assert_ok();
```

## Security

See [SECURITY.md](SECURITY.md) for the threat model and how to report a vulnerability.

## License

MIT
