# Security

## Reporting a vulnerability

Please don't open a public issue. Report it privately through GitHub's **Report a vulnerability** button on the repository's Security tab. You'll get a reply within 7 days.

## What this crate defends against

| Threat | Defence |
| --- | --- |
| Forged webhooks | HMAC-SHA512 over the exact raw body, compared in constant time. Unsigned or badly signed requests get `401`. |
| Replayed webhooks | Each event is recorded in the cache for 7 days (Paystack retries for 72 hours), so a captured webhook can't credit an order twice. `Paystack-Signature` also carries a timestamp, checked against a 5-minute window. |
| Retry storms after a failure | A failing listener forgets the event so Paystack's retry is processed, instead of being lost or applied twice. |
| Spoofed "payment succeeded" redirects | `verify_payment` asks Paystack directly and checks status, amount and currency against the price you pass in. `charge.success` webhooks are confirmed with the verify endpoint too. |
| Kobo/naira mix-ups | `Money` stores subunits with their currency, has no floating point, and refuses to combine currencies or overflow. |
| Leaked keys | `Secret` redacts `Debug`, has no `Display` or `Serialize`, and is zeroed on drop. Startup errors name the variable, never its value. The API host is fixed, so the secret key can't be sent elsewhere by configuration. |
| Path injection in references | References are limited to Paystack's characters and sent through `url_parameters`. |
| Oversized bodies and header abuse | Bodies over 256 KB are refused before hashing. Signature headers are length-limited, with at most 4 signatures. |
| Stolen secret key used for payouts | Transfers are off until `PAYSTACK_TRANSFERS_ENABLED=true`, capped per currency by `PAYSTACK_TRANSFER_LIMITS`, and, with the approval route on, Paystack only sends transfers this app recorded with the same amount, currency and recipient. |
| Double payouts | Every transfer needs your own reference. Reusing one for a different amount or recipient is refused locally; Paystack refuses duplicates. |
| Double billing | A second subscription with the same name is refused while the first is valid. |
| Stale or reordered subscription webhooks | The subscription's state is always fetched from the API, never taken from the webhook. |
| Subscription takeover | Webhooks are matched to stored subscriptions by code, then only to an unlinked checkout for the same customer and plan. Subscriptions for customers your app doesn't know are ignored. |
| Leaked cancel tokens | Paystack's `email_token`, which can cancel a subscription, is a `Secret` in memory and encrypted in the database. |
| Over-refunds | Refunds are checked against the verified payment: it must be paid, in the same currency, and the refund no larger. |
| Bad splits | Percentages are exact basis points and can't add up to more than 100%. Flat shares must be in the split's currency. |
| Redirects to look-alike sites | Checkout and card-management links from Paystack are only followed if they're `https` pages on `paystack.com`. |
| Path injection in codes | Every `PLN_`, `SUB_`, `CUS_`, `RCP_`, `TRF_`, `ACCT_` and `SPL_` code is checked for its prefix and characters before it's used, so a code for one object can't be passed as another. |
| Signature downgrade | Once a `whsec_` signing secret is set, the legacy header is refused unless explicitly allowed. |

## What it can't do for you

- **Check your prices.** `ChargeSucceeded` proves Paystack took the money. Your listener must still call `transaction.ensure_paid(order.total())` with the amount from your own database.
- **Make listeners idempotent.** Replay protection stops duplicate webhooks, but a queued listener can still be retried by your queue. Make fulfilment safe to run twice, for example by checking the order's status in the same database transaction.
- **Share replay state between servers** unless your default cache store is shared, such as Redis or the database. The transfer approval ledger needs the same.
- **Confirm the transfer approval format.** Paystack doesn't publish the approval request's exact shape. The route fails closed (anything it can't read is rejected), but test it with a small live transfer.
- **Confirm refunds.** `RefundUpdated` is based on the signed webhook only; Paystack's refund webhooks carry no id this crate can safely look up yet.
