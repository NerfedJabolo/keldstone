//! Static files with SPA fallback.
//!
//! ```sh
//! mkdir -p public
//! printf '<h1>hello</h1>' > public/index.html
//! cargo run -p rustify-framework --example static_site --features static-files
//! curl http://127.0.0.1:8080/
//! ```

use std::error::Error;

use rustify::{App, ServerConfig, StaticFiles};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let root = std::env::var("RUSTIFY_PUBLIC").unwrap_or_else(|_| "public".to_owned());
    let addr = std::env::var("RUSTIFY_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());

    let files = StaticFiles::new(root)?.spa_fallback(true);
    let mut app = App::new(());
    app.serve_static("/", files)?;

    let (server, handle) = app.bind(addr, ServerConfig::default()).await?;
    println!("listening on http://{}", handle.local_addr());
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            handle.shutdown();
        }
    });
    server.serve().await?;
    Ok(())
}
