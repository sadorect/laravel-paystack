//! Take a payment and verify it.
//!
//! ```shell
//! cargo run --example charge -- ada@example.com 2500.00
//! ```
//!
//! Open the printed checkout link, pay with a test card (4084 0840 8408 4081, CVV 408, any future
//! expiry), then press Enter. The example verifies the payment against the amount it asked for.

#[path = "support/mod.rs"]
mod support;

use laravel_paystack::{Currency, InitializeTransaction, Money, Paystack};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let email = support::arg(1, "charge <email> <naira, such as 2500.00>");
    let amount = support::arg(2, "charge <email> <naira, such as 2500.00>");
    let app = support::app();

    support::finish(
        app.scope(async || {
            let amount = Money::parse_major(&amount, Currency::Ngn)?;
            let paystack = laravel::resolve::<Paystack>().await?;
            let reference = format!("example-{}", laravel::str::random(16).to_lowercase());

            let started = paystack
                .initialize(InitializeTransaction::new(&email, amount).reference(&reference))
                .await?;

            println!("Reference: {}", started.reference);
            println!("Pay here:  {}", started.authorization_url);
            support::wait_for_enter("\nPress Enter after paying... ");

            match paystack.verify_payment(&started.reference, amount).await {
                Ok(transaction) => println!(
                    "Paid: {} by {:?} via {:?}",
                    transaction.amount, transaction.customer_email, transaction.channel
                ),
                Err(error) => println!("Not paid: {error}"),
            }

            Ok(())
        })
        .await,
    )
}
