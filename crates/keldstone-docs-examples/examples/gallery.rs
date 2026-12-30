//! Offline gallery runner for the documented Keldstone capability paths.
//!
//! ```sh
//! cargo run -p keldstone-docs-examples --example gallery
//! cargo run -p keldstone-docs-examples --example gallery -- cache-lease
//! ```

use std::error::Error;
use std::future::Future;

use keldstone_docs_examples::{
    adapters, auth, billing, cache_lease, client_workflow, database, flags_i18n, http, jobs, mail,
    observability, orgs, webhooks,
};

async fn report(
    label: &str,
    run: impl Future<Output = Result<String, Box<dyn Error>>>,
) -> Result<(), Box<dyn Error>> {
    println!("{label}: {}", run.await?);
    Ok(())
}

async fn run_all() -> Result<(), Box<dyn Error>> {
    report("core-http", http::run()).await?;
    report("auth", auth::run()).await?;
    report("orgs", orgs::run()).await?;
    report("jobs", jobs::run()).await?;
    report("mail", mail::run()).await?;
    report("webhooks", webhooks::run()).await?;
    report("billing", billing::billing_demo()).await?;
    report("sqlx", database::run()).await?;
    report("cache-lease", cache_lease::run()).await?;
    report("flags-i18n", flags_i18n::run()).await?;
    report("observability-endpoints", async {
        observability::endpoints_demo().await?;
        Ok("metrics and health endpoints verified".to_owned())
    })
    .await?;
    report("observability-shutdown", observability::shutdown_demo(None)).await?;
    report("adapters", adapters::run()).await?;
    report("client", client_workflow::run()).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let command = std::env::args().nth(1).unwrap_or_else(|| "all".to_owned());
    match command.as_str() {
        "all" => run_all().await?,
        "http" => report("core-http", http::run()).await?,
        "auth" => report("auth", auth::run()).await?,
        "orgs" => report("orgs", orgs::run()).await?,
        "jobs" => report("jobs", jobs::run()).await?,
        "mail" => report("mail", mail::run()).await?,
        "webhooks" => report("webhooks", webhooks::run()).await?,
        "billing" => report("billing", billing::billing_demo()).await?,
        "sqlx" => report("sqlx", database::run()).await?,
        "cache-lease" => report("cache-lease", cache_lease::run()).await?,
        "flags-i18n" => report("flags-i18n", flags_i18n::run()).await?,
        "observability" => {
            report("observability-endpoints", async {
                observability::endpoints_demo().await?;
                Ok("metrics and health endpoints verified".to_owned())
            })
            .await?;
            report("observability-shutdown", observability::shutdown_demo(None)).await?;
        }
        "adapters" => report("adapters", adapters::run()).await?,
        "client" => report("client", client_workflow::run()).await?,
        "help" | "--help" | "-h" => {
            println!(
                "usage: cargo run -p keldstone-docs-examples --example gallery -- <command>\n\
                 commands: all, http, auth, billing, orgs, jobs, mail, webhooks, sqlx, cache-lease, \
                 flags-i18n, observability, adapters, client, help"
            );
        }
        other => {
            return Err(
                format!("unknown command `{other}`; run with `help` to list commands").into(),
            );
        }
    }
    Ok(())
}
