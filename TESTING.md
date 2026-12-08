# Testing laravel-paystack end to end

This guide takes you from a fresh clone to real Paystack payments, subscriptions, refunds, splits and webhooks in test mode, then one small live transfer. Allow about an hour the first time.

There are three tools:

- **The test suite** (`cargo test`) runs everything against a fake Paystack. It needs no keys.
- **Examples** (`examples/`) are small command-line programs that talk to Paystack's real API with your test keys.
- **The demo app** (`demo/`) is a Laravel Rust app with Pay, Subscribe and Transfer buttons, the webhook route and the transfer approval route. You expose it with ngrok so Paystack can reach it.

> **Keys stay in your environment.** Put them in a `.env` file or export them in your shell. `.env` is ignored by git in both the crate and the demo. Never paste a key into code, an issue or a commit. If a key leaks, roll it in the dashboard straight away.

## 1. Before you start

You need:

- Rust 1.99 or newer: `rustup update stable`
- A Paystack account. Test mode works before your business is verified. Live mode needs a verified business.
- [ngrok](https://ngrok.com/download) and a free ngrok account: `ngrok config add-authtoken <token>`
- `sqlite3` is optional, for looking at the demo's database.

Run the suite once to check your toolchain:

```shell
cargo test
cargo test --features billable
```

## 2. Get your test keys

In the Paystack dashboard, switch to **Test mode** (top right), then:

1. **Settings > API Keys & Webhooks**: copy the test **secret key** (`sk_test_…`) and **public key** (`pk_test_…`).
2. **Developers > API configuration > Webhook signing secret**: create one and copy it (`whsec_…`). Test and live modes have separate secrets.

For the examples, export the secret key in your shell:

```shell
export PAYSTACK_SECRET_KEY=sk_test_...
```

The examples refuse to run with a live key unless you also set `PAYSTACK_ALLOW_LIVE=1`.

## 3. Test cards and accounts

Use any future expiry date.

| Scenario | Card number | CVV | PIN | OTP |
| --- | --- | --- | --- | --- |
| Success, no extra steps (reusable, good for subscriptions) | `4084 0840 8408 4081` | `408` | | |
| Success with PIN | `5078 5078 5078 5078 12` | `081` | `1111` | |
| Success with PIN and OTP | `5060 6666 6666 6666 666` | `123` | `1234` | `123456` |
| Declined | `4084 0800 0000 5408` | `001` | | |
| Insufficient funds | `4084 0800 0067 0037` | `787` | | |
| Refund fails | `4084 0800 0067 1803` | `180` | | |

Transfer recipient in test mode: Zenith Bank, bank code `057`, account `1000000001`.

> **Test mode allows only 3 account lookups a day against real bank codes such as `057`.** After that, Paystack answers `429: Test mode daily limit of 3 live bank resolves exceeded` until the next day. The test bank `001` resolves any account number without a limit, but Paystack won't create a transfer recipient or a subaccount for it, so it can't stand in for `057`.
>
> A transfer from the demo or the `transfer` example looks the account up and then creates a recipient, and the `split` example creates a subaccount. Paystack checks the account with the bank for each of these, so plan on **one transfer and one split a day**. The checks that are refused before reaching Paystack (disabled, over the limit, wrong admin token) make no lookups, so run them as often as you like.

These come from Paystack's [test payments guide](https://paystack.com/docs/payments/test-payments/), which also lists bank, USSD, mobile money (Ghana, Kenya) and EFT (South Africa) test details.

## 4. Try the examples

Each example prints what it's doing. Run them from the repository root.

```shell
# Take a payment, then verify it against the amount you asked for
cargo run --example charge -- you@example.com 2500.00

# Create a ₦1,000 monthly plan and pay the first charge (or pass an existing PLN_ code)
cargo run --example subscription -- you@example.com

# Refund the payment from the charge example, in full or in part
cargo run --example refund -- example-abc123
cargo run --example refund -- example-abc123 500.00

# Create a subaccount and pay it, keeping a ₦100 fee.
# Uses one of the day's few account lookups (see section 3)
cargo run --example split -- you@example.com

# Send ₦100 to the test account (transfers are off unless you turn them on).
# Uses the day's account lookups (see section 3): skip it on a day you'll test
# transfers from the demo
PAYSTACK_TRANSFERS_ENABLED=true PAYSTACK_TRANSFER_LIMITS="NGN 1000.00" \
    cargo run --example transfer -- 057 1000000001 100.00
```

Keep the plan code that the subscription example prints. The demo's Subscribe button uses it.

Webhooks from these go to whatever URL is set in your dashboard. To see them arrive, run the demo app next.

## 5. Run the demo app

```shell
cd demo
cp .env.example .env
cargo run -- key:generate     # writes APP_KEY into .env
```

Edit `demo/.env`:

- `PAYSTACK_SECRET_KEY`, `PAYSTACK_PUBLIC_KEY` and `PAYSTACK_WEBHOOK_SECRET` from step 2.
- `DEMO_PLAN_CODE`: the plan code from the subscription example.
- `DEMO_ADMIN_TOKEN`: at least 24 random characters, such as the output of `openssl rand -hex 16`. The Transfer button needs it, because the page is public once ngrok is running.

Create the database and start the server:

```shell
cargo run -- migrate
cargo run                      # serves http://localhost:8000
```

Open http://localhost:8000. You'll see the three buttons, your orders and the webhooks received.

Before connecting Paystack, check the webhook route with a locally signed request (from the repository root, in another terminal):

```shell
PAYSTACK_WEBHOOK_SECRET=whsec_... cargo run --example sign_webhook -- http://localhost:8000/api/paystack/webhook
```

Run the printed `curl` command. It should answer `200`, and the event appears on the demo page. Run it again: it still answers `200`, but the replay isn't logged twice. Change one character of the body in the command and it answers `401`.

## 6. Expose it with ngrok

```shell
ngrok http 8000
```

ngrok prints a forwarding address such as `https://abcd-1234.ngrok-free.app`. Then:

1. Set `APP_URL` in `demo/.env` to that address and restart the demo (`Ctrl+C`, `cargo run`). Paystack sends customers back to `APP_URL` after checkout.
2. Open the ngrok address in your browser. Free ngrok shows a warning page first; click through. Paystack's webhooks aren't affected by it.

The demo trusts ngrok's local proxy, so `request.ip()` is Paystack's real address. You can therefore turn on `PAYSTACK_WEBHOOK_ALLOWED_IPS=52.31.139.75,52.49.173.169,52.214.14.220` to accept webhooks from Paystack only.

Each time you restart ngrok on the free plan the address changes. Update `APP_URL` and the dashboard URLs when it does.

## 7. Point Paystack at the demo

In the dashboard, still in **Test mode**, go to **Settings > API Keys & Webhooks**:

- **Test Webhook URL**: `https://<your-ngrok-address>/api/paystack/webhook`
- **Test Callback URL**: leave it empty. The crate sends a callback URL with each transaction.

Only when you test transfers, set the **transfer approval URL** (Settings > Preferences > Transfers, under the approval options) to `https://<your-ngrok-address>/api/paystack/transfer-approval`. While it's set, Paystack asks the demo before every transfer and blocks the transfer if the demo doesn't answer, so **remove it when the demo isn't running**.

## 8. Test checklist (test mode)

Tick each one off. "Webhooks received" means the demo page's table; refresh it after each step.

**Payments**

- [ ] Pay ₦100 with `4084 0840 8408 4081`. You return to the demo and see **Paid**. The order shows `paid`. Webhooks show `charge.success` and `ChargeSucceeded … paid NGN 100.00`.
- [ ] Pay with the PIN and OTP card. Same result.
- [ ] Pay with the declined card. The callback page shows **Not paid**, and the order stays `pending`.
- [ ] Start a payment and close the checkout tab. The order stays `pending`.
- [ ] Open `/paystack/callback?reference=<a pending order's reference>` yourself. It shows **Not paid**: a forged redirect can't mark an order paid.

**Webhook security**

- [ ] In the dashboard's webhook logs, resend a `charge.success` event. It answers `200`, and no second `ChargeSucceeded` appears.
- [ ] Send a request with a wrong signature, such as the `sign_webhook` command with the body edited. It answers `401`.
- [ ] Set `PAYSTACK_WEBHOOK_SECRET` to a wrong `whsec_` value and restart. Paystack's webhooks now fail with `401` in the dashboard log. Put the right value back.

**Subscriptions**

- [ ] Click **Subscribe** and pay with `4084 0840 8408 4081`. The page shows the subscription as `incomplete` at first, then `active` once `subscription.create` arrives (refresh after a few seconds).
- [ ] Click **Subscribe** again with the same email. It's refused while the subscription is active, so a double click can't bill twice.
- [ ] Click **Cancel subscription**. The status becomes `non-renewing`: still valid until the next payment date. Webhooks show `SubscriptionChanged … non-renewing`.

**Refunds**

- [ ] Run `cargo run --example refund -- <reference of a paid order>`. Webhooks show `refund.pending` then `refund.processed` (this can take a few minutes).
- [ ] Run a partial refund larger than the payment. It's refused before reaching Paystack.
- [ ] Pay with the "refund fails" card and refund it. Webhooks show `refund.failed`.

**Splits**

- [ ] Run `cargo run --example split -- you@example.com` and pay. The transaction in the dashboard shows the subaccount's share and your ₦100 fee.

**Transfers (test mode)**

Run these in order. The first three are refused before reaching Paystack and make no account lookups. The ₦100 transfer uses the day's lookups (see section 3), so it checks the transfer and the approval route together.

- [ ] With `PAYSTACK_TRANSFERS_ENABLED=false`, the Transfer button is refused.
- [ ] Set `PAYSTACK_TRANSFERS_ENABLED=true` and restart. Try ₦2,000, above the ₦1,000 limit. It's refused at once, before reaching Paystack.
- [ ] Try a wrong admin token. You get `403`.
- [ ] Set the transfer approval URL in the dashboard, then send ₦100 to `057` / `1000000001` with your admin token. The page shows the transfer. The demo's terminal shows the approval request with no warning. Webhooks show `transfer.success` and `TransferSettled`. Test transfers may stay pending or need an OTP depending on your test settings.
- [ ] With the approval URL still set, start a transfer from the Paystack dashboard instead of the demo. The demo answers `400` and Paystack rejects it: only transfers the app started are approved.

## 9. One small live transfer

This is the only step that moves real money. It confirms that live keys, live webhooks and transfer approval work together. Use the smallest amount, to an account you own.

Before you start:

- [ ] Your business is verified in live mode, and your live balance has at least ₦200 plus fees.
- [ ] You have the account number and bank code of an account you own, and you've checked the bank code.

Steps:

1. In **Live mode** in the dashboard, copy the live secret key and create a live webhook signing secret.
2. In `demo/.env`, set:

   ```dotenv
   PAYSTACK_SECRET_KEY=sk_live_...
   PAYSTACK_PUBLIC_KEY=pk_live_...
   PAYSTACK_WEBHOOK_SECRET=whsec_...   # the live one
   PAYSTACK_TRANSFERS_ENABLED=true
   PAYSTACK_TRANSFER_LIMITS="NGN 200.00"
   PAYSTACK_TRANSFER_APPROVAL=true
   PAYSTACK_WEBHOOK_ALLOWED_IPS=52.31.139.75,52.49.173.169,52.214.14.220
   ```

3. Restart the demo and ngrok. Set `APP_URL` to the ngrok address.
4. In the dashboard (live mode), set the **Live Webhook URL** to `https://<ngrok>/api/paystack/webhook` and the **transfer approval URL** to `https://<ngrok>/api/paystack/transfer-approval`.
5. On the demo page, send **₦100** to your own account with your admin token. The account name shown must be yours.

Check:

- [ ] The demo's terminal logs the approval request, with no "Rejected" warning, and the transfer isn't blocked.
- [ ] The money arrives in your account.
- [ ] Webhooks show `transfer.success` and `TransferSettled … Success`.
- [ ] A ₦300 transfer is refused by the ₦200 limit.

If the approval request is rejected, note the warning in the terminal and the transfer's status in the dashboard, then remove the approval URL. Paystack doesn't publish the approval request's format, so this test is how we confirm it. Share the warning (never the keys) and the route can be adjusted.

**Afterwards:**

- [ ] Remove the live webhook URL and the transfer approval URL from the dashboard, or point them at your real app.
- [ ] Put test keys back in `demo/.env`, or delete the file. Set `PAYSTACK_TRANSFERS_ENABLED=false`.
- [ ] Stop ngrok.
- [ ] If a live key was ever pasted anywhere other than `.env`, roll it in the dashboard.

## Troubleshooting

| Symptom | Likely cause |
| --- | --- |
| The application won't start and names a `PAYSTACK_` variable | The value is the wrong kind, such as a `pk_` key in `PAYSTACK_SECRET_KEY`. The message names the variable, never the value. |
| Webhooks answer `401` | Wrong signing secret, test and live secrets mixed up, or the server clock is more than 5 minutes off. |
| Webhooks answer `403` | `PAYSTACK_WEBHOOK_ALLOWED_IPS` is set but the request didn't come through ngrok or another trusted proxy. |
| Subscription stays `incomplete` | `subscription.create` hasn't arrived. Check the webhook URL and the dashboard's webhook logs. |
| Transfers are blocked | The approval URL is set but the demo or ngrok isn't running, or the address changed. |
| `429: Test mode daily limit of 3 live bank resolves exceeded` | The day's test-mode account lookups are used up (see section 3). Try again tomorrow: bank `001` won't work instead. |
| Customers return to `localhost` after paying | `APP_URL` still points at localhost. Set it to the ngrok address and restart. |
