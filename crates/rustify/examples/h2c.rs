//! Prior-knowledge h2c listener.
//!
//! ```sh
//! cargo run -p rustify-framework --example h2c --features http2
//! curl --http2-prior-knowledge http://127.0.0.1:8080/scheme
//! ```

use std::error::Error;

use http::StatusCode;
use rustify::{App, Ctx, Http2Config, Input, RawCtx, Response, ServerConfig, TransportConfig};

#[derive(Input)]
struct UserInput {
    #[input(path)]
    id: u32,
}

async fn user(ctx: Ctx<UserInput, ()>) -> Response {
    Response::new(StatusCode::OK, ctx.id.to_string().into_bytes())
}

async fn scheme(ctx: RawCtx<()>) -> Response {
    Response::new(
        StatusCode::OK,
        ctx.request.scheme.as_str().as_bytes().to_vec(),
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = std::env::var("RUSTIFY_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());

    let mut app = App::new(());
    app.get("/users/{id}").input::<UserInput>().handle(user)?;
    app.get("/scheme").handle_raw(scheme)?;

    let transport = TransportConfig::new().http2(Http2Config::new());
    let (server, handle) = app
        .bind_transport(addr, ServerConfig::default(), transport)
        .await?;
    println!(
        "listening on http://{} (prior-knowledge h2c only)",
        handle.local_addr()
    );

    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            println!("shutting down");
            handle.shutdown();
        }
    });

    server.serve().await?;
    Ok(())
}
