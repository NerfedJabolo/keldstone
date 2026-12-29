//! Initialize telemetry, drain an HTTP server and worker, and stop hooks in order.
//!
//! ```sh
//! cargo run -p rustify-docs-examples --example observability_shutdown
//! ```
//!
//! The demo completes a queued job, then exits. Set `RUST_LOG=debug` to see
//! tracing output from the installed subscriber.

use std::error::Error;

use rustify_docs_examples::observability;
use rustify_telemetry::Telemetry;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let guard = Telemetry::builder("rustify-docs-examples")
        .service_version(env!("CARGO_PKG_VERSION"))
        .init()?;
    println!("{}", observability::shutdown_demo(Some(guard)).await?);
    Ok(())
}
