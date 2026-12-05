//! Create a subaccount and send a payment to it, keeping a fee.
//!
//! ```shell
//! cargo run --example split -- ada@example.com            # uses Paystack's test account
//! cargo run --example split -- ada@example.com 057 1000000001
//! ```
//!
//! In test mode, Paystack accepts Zenith Bank (`057`) account `1000000001`. The subaccount keeps
//! 90% of each payment it receives; this example also takes a flat ₦100 fee on the payment.

#[path = "support/mod.rs"]
mod support;

use laravel_paystack::{Bearer, CreateSubaccount, Currency, InitializeTransaction, Money, Paystack, Percentage};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let email = support::arg(1, "split <email> [bank code] [account number]");
    let bank_code = std::env::args().nth(2).unwrap_or_else(|| "057".into());
    let account_number = std::env::args().nth(3).unwrap_or_else(|| "1000000001".into());
    let app = support::app();

    support::finish(
        app.scope(async || {
            let paystack = laravel::resolve::<Paystack>().await?;

            let vendor = paystack
                .create_subaccount(CreateSubaccount::new(
                    "Example vendor",
                    &bank_code,
                    &account_number,
                    Percentage::whole(10)?,
                ))
                .await?;
            println!("Subaccount: {} (verified: {})", vendor.code, vendor.verified);

            let price = Money::major(2_000, Currency::Ngn)?;
            let fee = Money::major(100, Currency::Ngn)?;
            let started = paystack
                .initialize(InitializeTransaction::new(&email, price).subaccount(
                    &vendor.code,
                    Some(fee),
                    Bearer::Subaccount,
                ))
                .await?;

            println!("Pay here: {}", started.authorization_url);
            println!("After paying, the transaction in your dashboard shows the vendor's share and your {fee} fee.");

            Ok(())
        })
        .await,
    )
}
