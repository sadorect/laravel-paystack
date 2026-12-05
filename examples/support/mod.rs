//! Shared setup for the examples.
//!
//! Each example builds a small application with the Paystack provider and runs inside it. Keys
//! come only from the environment: export them in your shell or put them in a `.env` file in the
//! directory you run the example from (it's ignored by git).

#![allow(dead_code)]

use std::io::{self, BufRead, Write};

use laravel::Application;
use laravel_paystack::PaystackServiceProvider;

/// Build the application, refusing live keys unless `PAYSTACK_ALLOW_LIVE=1`.
pub fn app() -> Application {
    let key = std::env::var("PAYSTACK_SECRET_KEY").unwrap_or_default();
    if key.starts_with("sk_live_") && std::env::var("PAYSTACK_ALLOW_LIVE").as_deref() != Ok("1") {
        eprintln!(
            "PAYSTACK_SECRET_KEY is a live key. The examples are for test mode; set PAYSTACK_ALLOW_LIVE=1 to run them live."
        );
        std::process::exit(1);
    }

    Application::configure()
        .with_envs([("CACHE_STORE", "memory"), ("LOG_LEVEL", "warn")])
        .with_providers(|providers| {
            providers.add(PaystackServiceProvider);
        })
        .create()
}

/// The command-line argument at `index`, or exit with the usage message.
pub fn arg(index: usize, usage: &str) -> String {
    std::env::args().nth(index).unwrap_or_else(|| {
        eprintln!("Usage: {usage}");
        std::process::exit(2);
    })
}

/// Print a prompt and wait for Enter.
pub fn wait_for_enter(prompt: &str) {
    print!("{prompt}");
    io::stdout().flush().ok();
    io::stdin().lock().lines().next();
}

/// Print an error plainly and exit with a failure status.
pub fn finish(result: laravel::Result<()>) -> std::process::ExitCode {
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
