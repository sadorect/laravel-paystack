//! Sign a webhook body locally and print a `curl` command that sends it.
//!
//! ```shell
//! PAYSTACK_WEBHOOK_SECRET=whsec_... cargo run --example sign_webhook -- http://localhost:8000/api/paystack/webhook
//! cargo run --example sign_webhook -- http://localhost:8000/api/paystack/webhook '{"event":"charge.success","data":{...}}'
//! ```
//!
//! Use it to check your webhook route before connecting Paystack. The signature is made exactly
//! as Paystack makes it, with the current time.

use laravel_paystack::{Secret, signature};

fn main() {
    let Some(url) = std::env::args().nth(1) else {
        eprintln!("Usage: sign_webhook <webhook URL> [JSON body]");
        std::process::exit(2);
    };
    let body = std::env::args().nth(2).unwrap_or_else(|| {
        r#"{"event":"customeridentification.success","data":{"id":1,"customer_code":"CUS_local"}}"#.into()
    });
    let secret = std::env::var("PAYSTACK_WEBHOOK_SECRET").unwrap_or_default();
    if !secret.starts_with("whsec_") {
        eprintln!("Set PAYSTACK_WEBHOOK_SECRET to your whsec_ signing secret.");
        std::process::exit(1);
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or_default());
    let header = signature::sign(body.as_bytes(), &Secret::new(secret), "whk_local", now);

    let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    println!(
        "curl -i -X POST {} -H 'content-type: application/json' -H {} --data-raw {}",
        quote(&url),
        quote(&format!("paystack-signature: {header}")),
        quote(&body)
    );
}
