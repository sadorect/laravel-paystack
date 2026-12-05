//! Refund a payment, in full or in part.
//!
//! ```shell
//! cargo run --example refund -- example-abc123            # full refund
//! cargo run --example refund -- example-abc123 500.00     # refund ₦500
//! ```
//!
//! Use the reference of a paid test transaction, such as one from the `charge` example. The
//! refund is checked against the payment before it's sent: it can't be larger, or in another
//! currency.

#[path = "support/mod.rs"]
mod support;

use laravel_paystack::{CreateRefund, Money, Paystack};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let reference = support::arg(1, "refund <reference> [amount in the payment's currency]");
    let amount = std::env::args().nth(2);
    let app = support::app();

    support::finish(
        app.scope(async || {
            let paystack = laravel::resolve::<Paystack>().await?;

            let request = match amount {
                Some(amount) => {
                    let paid = paystack.verify(&reference).await?;
                    CreateRefund::partial(&reference, Money::parse_major(&amount, paid.amount.currency())?)
                }
                None => CreateRefund::full(&reference),
            };

            let refund = paystack
                .refund(request.merchant_note("laravel-paystack example"))
                .await?;
            println!("Refund {}: {} ({:?})", refund.id, refund.amount, refund.status);

            Ok(())
        })
        .await,
    )
}
