# keldstone

Published on crates.io as `keldstone`; the library target remains
`keldstone`, so application imports stay `use keldstone::...`.

Rust-first backend HTTP framework: typed routes and inputs, Problem Details,
guards/layers, streaming, and opt-in web/transport batteries.

```rust
use keldstone::{App, Ctx, Input, Json, JsonSchema, ServerConfig};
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
keldstone = { version = "1.4.0", features = ["batteries"] }
```

Credentialed CORS requires an exact origin allowlist:
`CorsConfig::permissive().allow_credentials(true)` grants no origins, and
`Origin: null` is rejected whenever credentials are enabled. Idempotency store
keys are versioned SHA-256 digests of the namespace, scope, and key; a
cancelled request keeps its pending claim until the in-progress lease expires
unless `IdempotencyConfig::abort_on_cancel(true)` is enabled.

WebSocket routes are available with the opt-in `websocket` feature. The
`websocket-deflate` feature adds RFC 7692 `permessage-deflate` negotiation for
typed JSON and codec routes through `WebSocketOptions::permessage_deflate` or
the matching route-builder method. Compression is disabled by default; clients
that do not offer a supported alternative keep using the ordinary uncompressed
session.

The optional `testing` feature adds the in-process `TestClient` and
real-listener `TestServer` helpers. `TestResponse` exposes case-insensitive
string and duplicate header accessors, and `TestServer` can open typed
WebSocket clients (`testing` + `websocket`) and parsed SSE streams (`testing`
alone) for end-to-end route tests without adding test-only client dependencies.

The opt-in `streaming-response` feature (included in `batteries`) adds
`NdjsonResponse` and `CsvResponse` for large exports. Both wrap a
`Stream<Item = Result<T, E>>`; register the route with
`.response_ndjson::<T>()` for NDJSON or `.response_bytes()` for CSV (the
existing opaque-byte contract). NDJSON writes one JSON value per line as
`application/x-ndjson`; CSV writes a header row plus `csv`-serialized records
as `text/csv; charset=utf-8`. Both send `Cache-Control: no-store` and
`X-Accel-Buffering: no`, and neither adds a filename/`Content-Disposition`
header. Headers are committed before items are polled, so a stream or encoding
error aborts the response instead of becoming a Problem Details response (this
also applies to the first item): open or validate potentially failing queries
before returning the stream. CSV cells are emitted verbatim; apply
`neutralize_csv_formula` to untrusted text cells that may start with a
spreadsheet formula marker. Tests use the `testing` feature and `TestClient`;
see `tests/streaming_response.rs`.

Core features and companion crates are documented in:

- [Batteries and feature reference](../../docs/batteries.md)
- [Framework guide](../../docs/framework.md)
- [Recipes](../../docs/recipes.md)
- [Integrations](../../docs/integrations.md)
- [Security checklist](../../docs/security.md)
- [API reference](https://docs.rs/keldstone)

Application services such as jobs, mail, notifications, webhooks, auth
sessions, organizations, SQLx stores, Redis stores, cache, leases, flags,
i18n, telemetry, and server adapters live in the optional `keldstone-*`
companion crates. The default dependency graph does not include them.
