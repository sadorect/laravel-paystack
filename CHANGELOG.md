# Changelog

## 0.2.0 (2026-12-08)

- Plans, customers and subscriptions, with `SubscriptionChanged` events.
- Cashier-style billing behind the `billable` feature: `Billable`, stored customers and subscriptions, checkout, cancel, resume and card management.
- Transfers: recipients, account resolution, transfers with required references, OTP finalization, `TransferSettled` events, an off-by-default switch, per-currency limits and a transfer approval route.
- Split payments: subaccounts, saved splits and per-transaction subaccount payments, with exact `Percentage` shares.
- Refunds, full and partial, checked against the verified payment, with `RefundUpdated` events.
- Per-feature currency checks for NGN, GHS, KES, ZAR and USD.
- Checkout and card-management links are only accepted from `paystack.com`.
- `Paystack::check_transfer` runs the transfer switch, limit and currency checks on their own, so an app can refuse a payout before looking up the account or creating the recipient. The demo and the `transfer` example call it first.
- Refund webhooks are read when Paystack sends the refund's `id` or `amount` as a string, as it does for `refund.*` events. They were dropped before, and `RefundUpdated` never fired.
- Runnable examples, a demo app and a TESTING.md guide for Paystack test mode. Examples refuse live keys unless `PAYSTACK_ALLOW_LIVE=1`.

## 0.1.0

- Payments: initialize, verify and `verify_payment`.
- Signed webhook route with replay protection, and `WebhookReceived` and `ChargeSucceeded` events.
- `Money`, `Secret` and the `PAYSTACK_*` configuration section.
