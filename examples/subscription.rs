//! Create a plan and subscribe a customer to it.
//!
//! ```shell
//! cargo run --example subscription -- ada@example.com            # creates a ₦1,000 monthly plan
//! cargo run --example subscription -- ada@example.com PLN_xxxxx  # uses an existing plan
//! ```
//!
//! Pay the first charge with a reusable test card (4084 0840 8408 4081, CVV 408). Paystack then
//! creates the subscription and sends `subscription.create` to your webhook URL. Run the demo app
//! behind ngrok to see it arrive (see TESTING.md).

#[path = "support/mod.rs"]
mod support;

use laravel_paystack::{CreatePlan, Currency, InitializeTransaction, Interval, Money, Paystack};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let email = support::arg(1, "subscription <email> [PLN_code]");
    let plan_code = std::env::args().nth(2);
    let app = support::app();

    support::finish(
        app.scope(async || {
            let paystack = laravel::resolve::<Paystack>().await?;

            let plan = if let Some(code) = plan_code {
                paystack.plan(&code).await?
            } else {
                let price = Money::major(1_000, Currency::Ngn)?;
                paystack
                    .create_plan(CreatePlan::new("Example monthly", price, Interval::Monthly).send_invoices(false))
                    .await?
            };
            println!(
                "Plan: {} ({}, {} {:?})",
                plan.code, plan.name, plan.amount, plan.interval
            );

            let reference = format!("example-sub-{}", laravel::str::random(12).to_lowercase());
            let started = paystack
                .initialize(
                    InitializeTransaction::new(&email, plan.amount)
                        .plan(&plan.code)
                        .reference(&reference),
                )
                .await?;

            println!("Pay the first charge here: {}", started.authorization_url);
            support::wait_for_enter("\nPress Enter after paying... ");

            let paid = paystack.verify_payment(&started.reference, plan.amount).await?;
            println!(
                "First charge paid: {}. Paystack now creates the subscription and sends subscription.create.",
                paid.amount
            );

            Ok(())
        })
        .await,
    )
}
