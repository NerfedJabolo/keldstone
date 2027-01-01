# Keldstone cookbook

Short recipes that combine the framework features covered in the
[framework guide](framework.md). The [CLI guide](cli.md) and
[integration guide](integrations.md) cover the developer workflow and official
SQLx/template crates.

For crate selection see [which crate do I use?](which-crate.md); for
global-vs-group-vs-route placement of auth, API-key, and organization context
see [middleware ordering and placement](middleware-ordering.md).

If you prefer to learn by building, the [learning path](tutorials/README.md)
walks through an authenticated bookmarks API with SQLite, jobs, mail, tests, and
a checked-in reference project.

## Start a project

```sh
keldstone new my-api
cd my-api
keldstone dev
```

The API starter has a typed JSON route, OpenAPI metadata, an exporter, and a
Dockerfile. Use `keldstone new my-site --template web` for a static site with
health endpoints and a typed status route, or
`keldstone new my-app --template full` for SQLx, Askama, and a migration.

## Export API artifacts

```sh
keldstone routes
keldstone openapi --out openapi.json
keldstone client client.ts
```

The commands use the starter's `src/bin/export.rs`; see the
[CLI guide](cli.md) for the convention and fallbacks. Starter exporters emit
manifest v2; the generated TypeScript client accepts v1 and v2. Export OpenAPI
from the same application with `App::openapi()` when the API surface changes.

## JSON API with typed inputs

```rust
use keldstone::{App, Ctx, Input, Json, JsonSchema};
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
    Json(User { id: ctx.input.id, name: "Keldstone".to_owned() })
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
use keldstone::auth::BearerToken;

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
    .layer(keldstone::TrustedProxies::loopback())
    .layer(keldstone::SecurityHeaders::new());
```

Use exact trusted proxy addresses in production. `TrustedProxies` reads
`X-Forwarded-For` and `X-Forwarded-Proto` only from those peers; update the CSP
if the built-in OpenAPI docs page is mounted.

## Sessions, CSRF, and auth

```rust
let sessions = keldstone::Sessions::new(
    keldstone::MemorySessionStore::new(),
    keldstone::sessions::Key::from(&[9u8; 64]),
);
let app = App::new(()).layer(sessions).layer(keldstone::Csrf::new());
```

Sessions default to a `Secure` cookie; set `.secure(false)` only for local
HTTP development. Use a shared `SessionStore` in multi-instance deployments.
Add `BearerToken`, `BasicCredentials`, or `ApiKey` fields to `#[derive(Input)]`
structs for authentication inputs.

For multi-instance sessions and rate limiting, use `keldstone-redis`:

```rust
use keldstone::RateLimit;
use keldstone_redis::{RedisRateLimitStore, RedisSessionStore};

let sessions = keldstone::Sessions::new(
    RedisSessionStore::connect("redis://127.0.0.1:6379").await?.prefix("my-app"),
    keldstone::sessions::Key::from(&[9u8; 64]),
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
keldstone = { version = "1.5.2", features = ["batteries"] }
```

```rust
use keldstone::multipart::{MultipartError, MultipartForm, MultipartLimits};

async fn upload(ctx: keldstone::RawCtx<()>) -> Result<keldstone::Text<String>, MultipartError> {
    let form = MultipartForm::from_request(
        &ctx.request,
        MultipartLimits::default()
            .max_total_bytes(64 * 1024 * 1024)
            .memory_threshold(256 * 1024),
    )
    .await?;
    let file = form.file("file").ok_or(MultipartError::Malformed)?;
    let note = form.text("note").unwrap_or("none");
    Ok(keldstone::Text(format!("note={note}; {} bytes", file.len())))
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

SSE handlers return `keldstone::Sse` from a stream; enable the `sse` feature (or
`batteries`). WebSocket handlers return a response from
`keldstone::websocket::accept`; enable `websocket` (and `websocket-http2` for
RFC 8441 HTTP/2 extended CONNECT). HTTP/3 WebSockets are not supported. Use
`accept_with_options` with `WebSocketOptions` for subprotocol selection,
heartbeats, and idle timeouts.

For cooperative background work, enable `.with_cancellation()` and capture
the request `CancellationToken` from extensions. Streaming response drop and
handler timeout cancel the token.

## Metrics and health

```rust
let metrics = keldstone::Metrics::new();
let mut app = App::new(()).with_metrics(metrics.clone());
app.get("/metrics").handle_raw(metrics.clone())?;
app.serve_liveness("/health/live")?;
app.serve_readiness(
    "/health/ready",
    keldstone::Health::new().check("database", || true),
)?;
```

Metrics use route templates, never raw paths. Readiness checks can be
synchronous closures or async checks (`Health::check_async`) with a per-check
timeout; use an atomic or precomputed state in synchronous checks, or an async
probe such as `keldstone-sqlx` pool readiness.

## Developer panel

Add the opt-in `keldstone-panel` companion crate and mount it after all routes
you want to inspect:

```rust
use keldstone_panel::Panel;

Panel::new().mount(&mut app, "/_keldstone")?;
// Open http://127.0.0.1:3000/_keldstone/ while developing.
```

The panel lists typed, raw, and WebSocket routes, shows their schemas, sends
same-origin test requests, displays streaming responses, and exports manifest
v5/OpenAPI snapshots. It is loopback-only by default and never proxies requests.
Use `Panel::allow_remote().authorize(...)` for remote access, and configure
`SecurityHeaders` with `keldstone_panel::RECOMMENDED_CSP` if you use its default
CSP. See the [developer panel guide](panel.md).

For a new project, `keldstone new my-api --with-panel` adds the dependency and a
debug-only mount automatically. `keldstone dev` then watches project inputs and
restarts on changes; use `keldstone dev --no-watch` for one-shot runs.

## SQLx

Add `keldstone-sqlx` and a SQLx driver, put `Database<DB>` in application state,
and call `db.pool()` from handlers. `DbError` maps SQLx failures to a safe 500
Problem Details response. See the
[integration guide](integrations.md#sqlx). The `full` starter is a complete
SQLx + Askama + migration example.

## Templates

Use `keldstone-templates` with either the `askama` or `minijinja` feature. See
the [template recipes](integrations.md#templates) for the response wrappers.

## HTTP/3 over QUIC

Enable `http3` (or use `batteries`) and attach a TLS configuration before
enabling HTTP/3:

```rust
use keldstone::{Http3Config, TlsConfig, TransportConfig};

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
keldstone-jobs = { version = "1.5.2", features = ["sqlite", "cron"] }
keldstone-mail = { version = "1.5.2", features = ["smtp", "jobs"] }
```

The full starter includes `src/bin/worker.rs` and `src/bin/jobs.rs`:

```sh
keldstone dev --bin worker
keldstone jobs -- list --status failed
keldstone jobs -- retry <job-id>
```

Jobs are at-least-once, so handlers must be idempotent. Configure retry,
timeout, uniqueness, queue, and priority through `JobOptions`. For application
data plus a job in one commit, use the `enqueue_in_*_transaction` helper for
SQLite, PostgreSQL, or MySQL. Workers stop claiming when their shutdown future
resolves and drain in-flight jobs. Queued mail and notifications use job
retries; use capture transports without external network in tests and never
log message bodies or provider credentials.

For recurring cleanup, enable `keldstone-jobs`'s `maintenance` feature (or
`keldstone-stack`'s `housekeeping` bundle) and register the cleanup handles on
a `Maintenance` runner. Nothing runs until the application explicitly starts
`run_until(shutdown)`; audit retention needs an explicit `AuditRetention`, and
webhook retention uses the bounded recommended policy. Webhook delivery
reconciliation is a separate opt-in handle (`webhooks_reconcile`) on the same
schedule; add it when you want the bounded recovery sweep scheduled. Prefer
job-backed maintenance when multiple instances serve traffic so a due slot is
not run once per instance. Never put secrets or message bodies in cleanup
errors or logs.

See [the integrations guide](integrations.md#background-jobs-and-scheduling)
for backend setup, Redis scripts, and mail/notification transports.

## Secrets and test fixtures

Resolve secret placeholders at config load time; the error names only the
missing secret:

```rust
use keldstone_config::{ConfigLoader, FileSecrets};

let settings: Settings = ConfigLoader::new()
    .add_file("config/default.toml")
    .env_prefix("KELDSTONE")
    .secret_source(FileSecrets::new("/run/secrets"))
    .secret_source(keldstone_config::EnvSecrets::new())
    .load()?;
```

Use `SecretString` for secret fields so Debug/Display stay redacted. In tests,
`keldstone-testkit` can provide an in-memory SQLite database (optionally with
migrations) and a captured mail transport:

```rust
let kit = keldstone_testkit::Testkit::new()?
    .with_sqlite_memory()
    .await?
    .with_memory_mail();
```

`keldstone new --template stack` wires those services into an `AppContext`;
`keldstone new --template fullstack` adds a Vite/TypeScript frontend.

For a stack/fullstack SQLite project, generate an app-owned CRUD scaffold and
optional admin page:

```sh
keldstone generate resource gadget --crud --admin
```

Apply the generated migration before using the routes, and protect
`/admin/gadget` with your own auth. The generated admin page is a simple
app-owned HTML/JS scaffold, not a framework admin runtime.

For a transactional outbox, enable `keldstone-jobs/outbox` and use
`enqueue_sqlite_transaction` (or the postgres/mysql helper) with an
`OutboxEvent` inside the application's data transaction. Mount an
`OutboxRegistry` on the worker; handlers are at-least-once and should
deduplicate by `event_id`.

For API keys, build an `ApiKeyService` with a store, mount
`keldstone_auth_api_key::ApiKeyRouter` for current-user management, and apply
`ApiKeyLayer` plus `ScopeGuard` to machine-facing routes. Record safe auth/key
events through `keldstone-audit`; never add credentials or request bodies to
audit metadata.

Keep `ApiKeyLayer` on the machine-facing group or route rather than the whole
app, and use separate groups for session and API-key authentication. See
[middleware ordering and placement](middleware-ordering.md#api-keys-jwt-and-mixed-authentication).

For ordered resource initialization, use `keldstone_stack::Lifecycle` hooks
(including `with_callbacks`) and `Lifecycle::readiness()`; generated stack
projects can enable the `lifecycle` battery for the starter wiring. Outbound
service calls can use `keldstone_http_client::HttpClient` with explicit retry and
body-size policy.

## Deploy

See the [deployment guide](deployment.md) for release builds, non-root
containers, health probes, reverse-proxy/TLS boundaries, graceful shutdown,
and feature selection.
