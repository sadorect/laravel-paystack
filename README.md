# laravel-paystack

Paystack payments and signed webhooks for [Laravel Rust](https://github.com/laravel/rust-framework).

- **Payments:** start a transaction, send the customer to checkout, and verify the payment on your server.
- **Webhooks:** a ready-made route that checks Paystack's signature, ignores replays, and turns events into Laravel events.
- **Money:** a typed `Money` amount, so kobo and naira can't be mixed up.
- **Secrets:** keys never appear in logs, errors or debug output.

> Status: 0.1, in development. Subscriptions, transfers, refunds and split payments come later.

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

Supported currencies: `NGN`, `GHS`, `KES`, `ZAR` and `USD`.

## Webhooks

The provider registers `POST /api/paystack/webhook` in the `api` group, so CSRF protection doesn't apply and no session is started. For each request it:

1. Rejects bodies over `PAYSTACK_WEBHOOK_MAX_BYTES`, and, if you set `PAYSTACK_WEBHOOK_ALLOWED_IPS`, any other source address.
2. Verifies the signature on the raw body, in constant time, and answers `401` if it fails.
3. Remembers the event in your cache, so a replayed or retried webhook is acknowledged but not processed twice.
4. Dispatches `WebhookReceived` for every event.
5. For `charge.success`, confirms the transaction with Paystack's verify endpoint and dispatches `ChargeSucceeded` only if the status, amount, currency and id all match.

If a listener fails, the event is forgotten and the route answers with an error, so Paystack retries it.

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
| `PAYSTACK_TIMEOUT` | `15` seconds | API timeout |

The application refuses to start if the secret key isn't an `sk_` key, the signing secret isn't a `whsec_` secret, the replay window is shorter than Paystack's 72-hour retry period, or no signature could ever be verified.

Only set `PAYSTACK_WEBHOOK_ALLOWED_IPS` once your application sees real client addresses. Behind a load balancer, configure trusted proxies first, or every webhook will be refused.

Replay protection uses your default cache store. Use a shared store such as Redis or the database when you run more than one server.

## Testing

Use Laravel's HTTP fake for the API, and `signature::sign` to send signed webhooks:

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
