//! Send a transfer to a bank account.
//!
//! ```shell
//! PAYSTACK_TRANSFERS_ENABLED=true PAYSTACK_TRANSFER_LIMITS="NGN 1000.00" \
//!     cargo run --example transfer -- 057 1000000001 100.00
//! ```
//!
//! Transfers are off unless `PAYSTACK_TRANSFERS_ENABLED=true`, and the limit stops anything
//! larger than you meant. The account name is checked with the bank and shown before anything is
//! sent. In test mode, use Zenith Bank (`057`) account `1000000001`. If your business uses OTPs,
//! you'll be asked for the code Paystack sends.

#[path = "support/mod.rs"]
mod support;

use laravel_paystack::{CreateRecipient, Currency, InitiateTransfer, Money, Paystack, RecipientType, TransferStatus};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let usage = "transfer <bank code> <account number> <naira, such as 100.00>";
    let bank_code = support::arg(1, usage);
    let account_number = support::arg(2, usage);
    let amount = support::arg(3, usage);
    let app = support::app();

    support::finish(
        app.scope(async || {
            let paystack = laravel::resolve::<Paystack>().await?;
            let amount = Money::parse_major(&amount, Currency::Ngn)?;
            paystack.check_transfer(amount)?;

            let account = paystack.resolve_account(&account_number, &bank_code).await?;
            println!("Account: {} ({})", account.account_name, account.account_number);
            support::wait_for_enter(&format!(
                "Send {amount} to this account? Press Enter to continue, Ctrl+C to stop... "
            ));

            let recipient = paystack
                .create_recipient(CreateRecipient::new(
                    RecipientType::Nuban,
                    &account.account_name,
                    &account_number,
                    &bank_code,
                    Currency::Ngn,
                ))
                .await?;

            let reference = format!("example-payout-{}", laravel::str::random(12).to_lowercase());
            let mut transfer = paystack
                .transfer(InitiateTransfer::new(&recipient.code, amount, &reference).reason("laravel-paystack example"))
                .await?;

            if transfer.status == TransferStatus::Otp {
                print!("Enter the OTP Paystack sent: ");
                std::io::Write::flush(&mut std::io::stdout()).ok();
                let mut otp = String::new();
                std::io::stdin().read_line(&mut otp).ok();
                transfer = paystack.finalize_transfer(&transfer.code, otp.trim()).await?;
            }

            println!(
                "Transfer {} ({}): {:?}",
                transfer.code, transfer.reference, transfer.status
            );
            println!("Check it later with the transfer.success webhook, or verify_transfer(\"{reference}\").");

            Ok(())
        })
        .await,
    )
}
