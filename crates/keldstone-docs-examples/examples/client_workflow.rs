//! Export the sample contract and regenerate the checked-in Rust client.
//!
//! ```sh
//! cargo run -p keldstone-docs-examples --example client_workflow
//! cargo run -p keldstone-docs-examples --example client_workflow -- --write
//! cargo run -p keldstone-docs-examples --example client_workflow -- \
//!   --output target/items-client.rs
//! ```

use std::error::Error;
use std::path::PathBuf;

use keldstone_docs_examples::client_workflow;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    if let Some(arg) = args.next() {
        match arg.as_str() {
            "--write" => {
                let manifest = client_workflow::manifest_json()?;
                std::fs::write(client_workflow::MANIFEST_PATH, manifest)?;
                println!(
                    "wrote {} from the sample application",
                    client_workflow::MANIFEST_PATH
                );
                return Ok(());
            }
            "--output" => {
                let path = args
                    .next()
                    .map(PathBuf::from)
                    .ok_or("--output requires a path")?;
                let manifest = client_workflow::validate_contract()?;
                let generated = keldstone_client_gen::generate_manifest_v6(&manifest)?;
                std::fs::write(&path, generated.source())?;
                println!("wrote generated client to {}", path.display());
                return Ok(());
            }
            "--check" => {
                client_workflow::validate_contract()?;
                println!("manifest v6 matches the sample application");
                return Ok(());
            }
            other => {
                return Err(format!("unknown argument: {other}").into());
            }
        }
    }
    println!("{}", client_workflow::run().await?);
    Ok(())
}
