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
| Signature downgrade | Once a `whsec_` signing secret is set, the legacy header is refused unless explicitly allowed. |

## What it can't do for you

- **Check your prices.** `ChargeSucceeded` proves Paystack took the money. Your listener must still call `transaction.ensure_paid(order.total())` with the amount from your own database.
- **Make listeners idempotent.** Replay protection stops duplicate webhooks, but a queued listener can still be retried by your queue. Make fulfilment safe to run twice, for example by checking the order's status in the same database transaction.
- **Share replay state between servers** unless your default cache store is shared, such as Redis or the database.
