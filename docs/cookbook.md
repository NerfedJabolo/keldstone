# Rustify cookbook

Short recipes that combine the framework features covered in the
[framework guide](framework.md). The [CLI guide](cli.md) and
[integration guide](integrations.md) cover the developer workflow and official
SQLx/template crates.

## Start a project

```sh
rustify new my-api
cd my-api
rustify dev
```

The API starter has a typed JSON route, OpenAPI metadata, an exporter, and a
Dockerfile. Use `rustify new my-site --template web` for a static site with
health endpoints and a typed status route, or
`rustify new my-app --template full` for SQLx, Askama, and a migration.

## Export API artifacts

```sh
rustify routes
rustify openapi --out openapi.json
rustify client client.ts
```

The commands use the starter's `src/bin/export.rs`; see the
[CLI guide](cli.md) for the convention and fallbacks. Starter exporters emit
manifest v2; the generated TypeScript client accepts v1 and v2. Export OpenAPI
from the same application with `App::openapi()` when the API surface changes.

## JSON API with typed inputs

```rust
use rustify::{App, Ctx, Input, Json, JsonSchema};
use serde::{Deserialize, Serialize};

#[derive(Input)]
struct UserInput {
    #[input(path, min = 1)]
    id: u32,
    #[input(query, min_len = 1, max_len = 80)]
    q: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct User {
    id: u32,
    name: String,
}

async fn get_user(ctx: Ctx<UserInput, ()>) -> Json<User> {
    Json(User { id: ctx.input.id, name: "Rustify".to_owned() })
}

let mut app = App::new(());
app.get("/users/{id}")
    .input::<UserInput>()
    .operation_id("getUser")
    .summary("Get one user")
    .tag("users")
    .handle(get_user)?;
```

## OpenAPI auth and group tags

Canonical auth extractors generate OpenAPI security schemes automatically, and
group tags are inherited by routes registered afterwards:

```rust
use rustify::auth::BearerToken;

#[derive(Input)]
struct Auth {
    #[input(header = "authorization")]
    token: BearerToken,
}

let mut app = App::new(());
app.group("/v1", |group| {
    group.tag("v1");
    group.get("/me")
        .input::<Auth>()
        .operation_id("getMe")
        .handle(me)?;
    Ok(())
})?;
```

## Security headers and trusted proxies

```rust
let app = App::new(())
    .layer(rustify::TrustedProxies::loopback())
    .layer(rustify::SecurityHeaders::new());
```

Use exact trusted proxy addresses in production. `TrustedProxies` reads
`X-Forwarded-For` and `X-Forwarded-Proto` only from those peers; update the CSP
if the built-in OpenAPI docs page is mounted.

## Sessions, CSRF, and auth

```rust
let sessions = rustify::Sessions::new(
    rustify::MemorySessionStore::new(),
    rustify::sessions::Key::from(&[9u8; 64]),
);
let app = App::new(()).layer(sessions).layer(rustify::Csrf::new());
```

Sessions default to a `Secure` cookie; set `.secure(false)` only for local
HTTP development. Use a shared `SessionStore` in multi-instance deployments.
Add `BearerToken`, `BasicCredentials`, or `ApiKey` fields to `#[derive(Input)]`
structs for authentication inputs.

For multi-instance sessions and rate limiting, use `rustify-redis`:

```rust
use rustify::RateLimit;
use rustify_redis::{RedisRateLimitStore, RedisSessionStore};

let sessions = rustify::Sessions::new(
    RedisSessionStore::connect("redis://127.0.0.1:6379").await?.prefix("my-app"),
    rustify::sessions::Key::from(&[9u8; 64]),
);
let limiter = RateLimit::new(100, std::time::Duration::from_secs(60))
    .with_store(
        RedisRateLimitStore::connect("redis://127.0.0.1:6379")
            .await?
            .prefix("my-app"),
    );
```

## Streaming upload with multipart

```toml
[dependencies]
rustify = { version = "1.0.0", features = ["batteries"] }
```

```rust
use rustify::multipart::{MultipartError, MultipartForm, MultipartLimits};

async fn upload(ctx: rustify::RawCtx<()>) -> Result<rustify::Text<String>, MultipartError> {
    let form = MultipartForm::from_request(
        &ctx.request,
        MultipartLimits::default()
            .max_total_bytes(64 * 1024 * 1024)
            .memory_threshold(256 * 1024),
    )
    .await?;
    let file = form.file("file").ok_or(MultipartError::Malformed)?;
    let note = form.text("note").unwrap_or("none");
    Ok(rustify::Text(format!("note={note}; {} bytes", file.len())))
}

app.post("/upload")
    .stream_request_body()
    .handle_raw(upload)?;
```

Start the server with
`ServerConfig::default().with_streaming_request_bodies()` to avoid buffering
the whole upload. Larger configured multipart limits also need a matching
engine body limit. Multipart files spill to temporary files above
`memory_threshold` and are deleted when the `Upload` drops. Use
`Upload::open` for a pass-through async reader.

## Server-sent events and WebSockets

SSE handlers return `rustify::Sse` from a stream; enable the `sse` feature (or
`batteries`). WebSocket handlers return a response from
`rustify::websocket::accept`; enable `websocket` (and `websocket-http2` for
RFC 8441 HTTP/2 extended CONNECT). HTTP/3 WebSockets are not supported. Use
`accept_with_options` with `WebSocketOptions` for subprotocol selection,
heartbeats, and idle timeouts.

For cooperative background work, enable `.with_cancellation()` and capture
the request `CancellationToken` from extensions. Streaming response drop and
handler timeout cancel the token.

## Metrics and health

```rust
let metrics = rustify::Metrics::new();
let mut app = App::new(()).with_metrics(metrics.clone());
app.get("/metrics").handle_raw(metrics.clone())?;
app.serve_liveness("/health/live")?;
app.serve_readiness(
    "/health/ready",
    rustify::Health::new().check("database", || true),
)?;
```

Metrics use route templates, never raw paths. Readiness checks are synchronous;
read an atomic or a precomputed pool state in the check closure.

## SQLx

Add `rustify-sqlx` and a SQLx driver, put `Database<DB>` in application state,
and call `db.pool()` from handlers. `DbError` maps SQLx failures to a safe 500
Problem Details response. See the
[integration guide](integrations.md#sqlx). The `full` starter is a complete
SQLx + Askama + migration example.

## Templates

Use `rustify-templates` with either the `askama` or `minijinja` feature. See
the [template recipes](integrations.md#templates) for the response wrappers.

## HTTP/3 over QUIC

Enable `http3` (or use `batteries`) and attach a TLS configuration before
enabling HTTP/3:

```rust
use rustify::{Http3Config, TlsConfig, TransportConfig};

let transport = TransportConfig::new()
    .tls(TlsConfig::from_pem_files("cert.pem", "key.pem")?)
    .http3(Http3Config::new())?;
let (server, handle) = app
    .bind_transport("0.0.0.0:443", ServerConfig::default(), transport)
    .await?;
```

The server serves HTTP/3 over UDP on the same port as TCP. Expose UDP in the
firewall/load balancer and publish `Alt-Svc` separately. The first HTTP/3
surface supports typed/raw routes, streaming request bodies, and streaming
responses; WebTransport, extended CONNECT, 0-RTT, and trailer visibility are
not included.

## Background jobs and mail

Use the optional companion crates for durable work instead of blocking a
request handler:

```toml
rustify-jobs = { version = "1.0.0", features = ["sqlite", "cron"] }
rustify-mail = { version = "1.0.0", features = ["smtp", "jobs"] }
```

The full starter includes `src/bin/worker.rs` and `src/bin/jobs.rs`:

```sh
rustify dev --bin worker
rustify jobs -- list --status failed
rustify jobs -- retry <job-id>
```

Jobs are at-least-once, so handlers must be idempotent. Configure retry,
timeout, uniqueness, queue, and priority through `JobOptions`. For application
data plus a job in one commit, use the `enqueue_in_*_transaction` helper for
SQLite, PostgreSQL, or MySQL. Workers stop claiming when their shutdown future
resolves and drain in-flight jobs. Queued mail and notifications use job
retries; use capture transports without external network in tests and never
log message bodies or provider credentials.

See [the integrations guide](integrations.md#background-jobs-and-scheduling)
for backend setup, Redis scripts, and mail/notification transports.

## Deploy

See the [deployment guide](deployment.md) for release builds, non-root
containers, health probes, reverse-proxy/TLS boundaries, graceful shutdown,
and feature selection.
