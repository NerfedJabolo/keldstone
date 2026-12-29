//! Runnable server for the core HTTP, sessions, CSRF, and static-file example.
//!
//! ```sh
//! cargo run -p keldstone-docs-examples --example core_server
//! curl 'http://127.0.0.1:8080/api/users/42?verbose=true'
//! curl -i http://127.0.0.1:8080/forms/token
//! curl http://127.0.0.1:8080/assets/index.html
//! ```

use std::error::Error;
use std::path::PathBuf;

use keldstone::ServerConfig;
use keldstone_docs_examples::http;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let address = std::env::var("KELDSTONE_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let app = http::build_core_app(&assets)?;
    let (server, handle) = app.bind(&address, ServerConfig::default()).await?;
    println!("core gallery listening on http://{}", handle.local_addr());
    println!("try: GET /api/users/42?verbose=true, POST /session/login, GET /session/me,");
    println!("     GET /forms/token, POST /forms/echo, GET /assets/index.html");
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            handle.shutdown();
        }
    });
    server.serve().await?;
    Ok(())
}
