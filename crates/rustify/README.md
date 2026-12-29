# rustify-framework

Published on crates.io as `rustify-framework`; the library target remains
`rustify`, so application imports stay `use rustify::...`.

Rust-first backend HTTP framework: typed routes and inputs, Problem Details,
guards/layers, streaming, and opt-in web/transport batteries.

```rust
use rustify::{App, Ctx, Input, Json, JsonSchema, ServerConfig};
use serde::{Deserialize, Serialize};

#[derive(Input)]
struct Hello {
    #[input(path, min_len = 1)]
    name: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Greeting {
    message: String,
}

async fn hello(ctx: Ctx<Hello, ()>) -> Json<Greeting> {
    Json(Greeting {
        message: format!("hello, {}", ctx.input.name),
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = App::new(());
    app.get("/hello/{name}").input::<Hello>().handle(hello)?;
    let (server, _handle) = app.bind("127.0.0.1:3000", ServerConfig::default()).await?;
    server.serve().await?;
    Ok(())
}
```

The default build is lean. Enable individual features or the `batteries`
meta-feature:

```toml
rustify = { package = "rustify-framework", version = "1.0.0", features = ["batteries"] }
```

WebSocket routes are available with the opt-in `websocket` feature. The
`websocket-deflate` feature adds RFC 7692 `permessage-deflate` negotiation for
typed JSON and codec routes through `WebSocketOptions::permessage_deflate` or
the matching route-builder method. Compression is disabled by default; clients
that do not offer a supported alternative keep using the ordinary uncompressed
session.

Core features and companion crates are documented in:

- [Batteries and feature reference](../../docs/batteries.md)
- [Framework guide](../../docs/framework.md)
- [Recipes](../../docs/recipes.md)
- [Integrations](../../docs/integrations.md)
- [Security checklist](../../docs/security.md)
- [API reference](https://docs.rs/rustify-framework)

Application services such as jobs, mail, notifications, webhooks, auth
sessions, organizations, SQLx stores, Redis stores, cache, leases, flags,
i18n, telemetry, and server adapters live in the optional `rustify-*`
companion crates. The default dependency graph does not include them.
