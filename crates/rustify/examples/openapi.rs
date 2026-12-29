//! OpenAPI export and self-contained documentation UI.
//!
//! ```sh
//! cargo run -p rustify-framework --example openapi --features openapi
//! curl http://127.0.0.1:8080/openapi.json
//! # open http://127.0.0.1:8080/docs
//! ```

use std::error::Error;

use rustify::{App, Ctx, Input, Json, JsonSchema, OpenApiDocs, OpenApiInfo, ServerConfig};
use serde::{Deserialize, Serialize};

#[derive(Input)]
struct HelloInput {
    #[input(path, min_len = 1, max_len = 32)]
    name: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Greeting {
    message: String,
}

async fn hello(ctx: Ctx<HelloInput, ()>) -> Json<Greeting> {
    Json(Greeting {
        message: format!("hello, {}", ctx.input.name),
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = std::env::var("RUSTIFY_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let mut app = App::new(());
    app.get("/hello/{name}")
        .input::<HelloInput>()
        .operation_id("hello")
        .summary("Say hello")
        .tag("demo")
        .handle(hello)?;

    let api = app.openapi_with(OpenApiInfo::new("Hello API", "1.0.0"))?;
    app.get("/openapi.json").handle_raw(api.clone())?;
    app.get("/docs")
        .handle_raw(OpenApiDocs::new("/openapi.json"))?;

    let (server, handle) = app.bind(addr, ServerConfig::default()).await?;
    println!("listening on http://{}", handle.local_addr());
    println!("docs at http://{}/docs", handle.local_addr());
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            handle.shutdown();
        }
    });
    server.serve().await?;
    Ok(())
}
