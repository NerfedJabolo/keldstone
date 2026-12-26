# Official integrations

The main Rustify crate stays lean. Separate opt-in crates provide official SQLx,
template-engine, and Redis integrations.

## SQLx

```toml
[dependencies]
rustify-sqlx = "1.0.0"
sqlx = { version = "0.8", default-features = false, features = ["runtime-tokio", "postgres"] }
```

`rustify-sqlx` exposes a generic `Database<DB>` wrapper over
`sqlx::Pool<DB>`:

```rust
use rustify::{App, Ctx, Json};
use rustify_sqlx::{Database, DbError};
use sqlx::Postgres;

#[derive(Clone)]
struct State {
    db: Database<Postgres>,
}

async fn count(ctx: Ctx<(), State>) -> Result<Json<Count>, DbError> {
    let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(ctx.state().db.pool())
        .await?;
    Ok(Json(Count { users }))
}
```

Available helpers are `new`, `pool`, `into_pool`, `close`, `begin`, and `ping`;
the wrapper also implements `Clone`, `Deref<Target = Pool<DB>>`, and
`From<Pool<DB>>`. `DbError` converts SQLx errors into a safe 500 Problem
Details response without exposing database details to clients.

The crate does not choose a driver by default. Enable SQLx drivers through the
application's normal SQLx dependency; the optional `sqlite`, `postgres`, and
`mysql` Cargo features are available for the example and tests. Migrations,
pool sizing, and transaction policy remain application-owned.

### Sessions

Enable the optional `sessions` feature to use `SqlxSessionStore`. It stores
sessions in the fixed `rustify_sessions` table and supports SQLite, PostgreSQL,
and MySQL placeholder styles:

```toml
rustify-sqlx = { version = "1.0.0", features = ["sessions"] }
```

Create the table during application migration (applications own the schema):

```sql
CREATE TABLE IF NOT EXISTS rustify_sessions (
  id VARCHAR(255) PRIMARY KEY NOT NULL,
  data TEXT NOT NULL,
  expires_at BIGINT NOT NULL
);
-- Optional for cleanup/index scans:
CREATE INDEX IF NOT EXISTS rustify_sessions_expires_at
  ON rustify_sessions (expires_at);
```

`rustify_sqlx::CREATE_SESSIONS_TABLE_SQL` carries the table DDL for use in a
migration or test. Then wire the store into sessions:

```rust
use rustify::sessions::{Key, Sessions};
use rustify_sqlx::SqlxSessionStore;

let sessions = Sessions::new(
    SqlxSessionStore::new(db.clone()),
    Key::from(&[7u8; 64]),
);
```

`SqlxSessionStore::from_pool(pool)` is also available. Saving runs a transaction
that deletes the old row and inserts the new row (no dialect-specific upsert),
`load` returns `None` for expired rows, and `data` is stored as JSON text.
`delete` is a single delete, and `purge_expired()` removes expired rows—schedule
it from your application's maintenance task. Database errors surface as
session-store errors, which the sessions layer maps to a safe 500 response; SQL
details are never sent to clients.

PostgreSQL and MySQL integration tests are feature-gated and skip without a URL:

```sh
RUSTIFY_TEST_POSTGRES_URL=postgres://user:pass@localhost/db \
  cargo test -p rustify-sqlx --features sessions,postgres --test drivers
RUSTIFY_TEST_MYSQL_URL=mysql://user:pass@localhost/db \
  cargo test -p rustify-sqlx --features sessions,mysql --test drivers
```

```sh
cargo run -p rustify-sqlx --example sqlite --features sqlite
```

The CLI `full` starter combines this wrapper with Askama and one migration:

```sh
rustify new my-app --template full
```

## ACME certificates

The optional `rustify-acme` crate is an experimental HTTP-01 ACME companion.
It uses the maintained `instant-acme` client, integrates with the native
`CertificateReloader` from `rustify`/`rustify-http`, and does not add ACME to
the core or default dependency graph. Use
`AcmeConfig::root_certificate_file(path)` to trust a private or test ACME CA such
as Pebble; public ACME providers use the platform trust store by default:

```toml
rustify-acme = "1.0.0"
```

```rust
use rustify::{App, CertificateReloader, TlsConfig, TransportConfig};
use rustify_acme::{Acme, AcmeConfig, HTTP01_ROUTE, LetsEncrypt};

let reloader = CertificateReloader::new();
let acme = Acme::new(
    AcmeConfig::new(LetsEncrypt::Staging.url(), ["example.com"])
        .email("ops@example.com")
        .terms_of_service_agreed(true),
    reloader.clone(),
);

let mut app = App::new(());
app.get(HTTP01_ROUTE)
    .handle_raw(acme.challenge_handler())?;

// Run this app on port 80 for HTTP-01 validation, then run `acme.provision()`
// from a startup task or external scheduler. The returned certificate and
// private key are also installed in `reloader` as its default certificate.
let certificate = acme.provision().await?;

// Persist `certificate.certificate_pem`, `certificate.private_key_pem`, and
// `certificate.account_credentials_json`; for a later order, pass the
// credentials back with `AcmeConfig::account_credentials_json`.
let transport = TransportConfig::new().tls(TlsConfig::from_reloader(reloader)?);
```

`Acme::provision` creates an account when no credentials are supplied, creates
the order, publishes HTTP-01 key authorizations, marks challenges ready, polls
the order, finalizes it, downloads the certificate, and atomically swaps the
default certificate in the reloader. Challenge entries are removed on success
and failure. Terms must be accepted explicitly; wildcard domains are rejected
because HTTP-01 cannot validate them.

Only HTTP-01 is implemented. TLS-ALPN-01, DNS-01, automatic renewal scheduling,
account storage, and running the port-80 listener are application or deployment
responsibilities. Use the staging directory for testing and review the ACME
provider's rate limits and terms before production use. The shared reloader
updates new TLS connections, including HTTP/2 and HTTP/3; established
connections keep their handshake certificate.

For a real local ACME exercise, start Pebble and point the optional
`crates/rustify-acme/tests/pebble.rs` test at its directory, root CA, and
HTTP-01 listener. Pebble validates HTTP-01 on port 5002 by default:

```sh
export RUSTIFY_TEST_PEBBLE_DIRECTORY=https://localhost:14000/dir
export RUSTIFY_TEST_PEBBLE_ROOT=/path/to/pebble-root.pem
export RUSTIFY_TEST_ACME_DOMAIN=localhost
export RUSTIFY_TEST_ACME_BIND=0.0.0.0:5002
cargo test -p rustify-acme --test pebble -- --nocapture
```

The test skips unless `RUSTIFY_TEST_PEBBLE_DIRECTORY` is set. It starts the
Rustify challenge server, runs `Acme::provision`, and requires the returned
certificate and key to be non-empty. Use Pebble's `/roots/0` management endpoint
to obtain the root certificate, and configure the challenge domain to resolve to
the host running the test.

## Templates

```toml
[dependencies]
rustify-templates = { version = "1.0.0", features = ["askama"] }
# or features = ["minijinja"]
askama = "0.15" # required when using the askama wrapper
```

### Askama

```rust
use rustify_templates::Askama;

#[derive(askama::Template)]
#[template(source = "<h1>Hello {{ name }}</h1>", ext = "html")]
struct Hello {
    name: &'static str,
}

async fn page(_ctx: rustify::Ctx<(), ()>) -> Askama<Hello> {
    Askama(Hello { name: "Rustify" })
}
```

`Askama<T>` implements `IntoResponse` and returns an HTML response.

### MiniJinja

```rust
use rustify_templates::Templates;

let mut templates = Templates::new();
templates.add_template("hello", "<h1>Hello {{ name }}</h1>")?;
let html = templates.render("hello", serde_json::json!({"name": "Rustify"}))?;
```

`Templates::add_template` accepts static names/sources in this release.
Rendering returns `rustify::Html<String>`; rendering failures become a safe
500 Problem Details response if returned as `TemplateError`.

Both engines are thin response integrations. Template loading/reloading,
asset hashing, minification, and cache headers remain application or reverse
proxy concerns.

## Redis stores

```toml
[dependencies]
rustify-redis = "1.0.0"
```

The crate enables both the `sessions` and `rate-limit` features by default and
uses one `redis::aio::ConnectionManager` per store; select either feature with
`default-features = false` when only one store is needed:

```rust
use rustify::sessions::{Key, Sessions};
use rustify::RateLimit;
use rustify_redis::{RedisRateLimitStore, RedisSessionStore};

let session_store = RedisSessionStore::connect("redis://127.0.0.1:6379")
    .await?
    .prefix("my-app");
let sessions = Sessions::new(session_store, Key::from(&[7u8; 64]));

let rate_store = RedisRateLimitStore::connect("redis://127.0.0.1:6379")
    .await?
    .prefix("my-app");
let limiter = RateLimit::new(100, std::time::Duration::from_secs(60))
    .with_store(rate_store);
```

`RedisSessionStore` implements `SessionStore`; `RedisRateLimitStore` implements
`RateLimitStore` and uses an atomic Redis script for the fixed window. Store
errors are returned to session handling and fail open for rate limiting.
The stores currently use a single connection manager; Redis Cluster and
Sentinel discovery are not included.

The crate also has opt-in `idempotency` and `response-cache` features:

```toml
rustify-redis = { version = "1.0.0", default-features = false, features = ["idempotency", "response-cache"] }
```

`RedisIdempotencyStore` implements the `IdempotencyStore` claim/complete/abort
protocol with atomic Lua transitions and in-progress leases.
`RedisResponseCacheStore` implements `ResponseCacheStore` and stores the
uncompressed response snapshot with a TTL. The rate-limit store implements
fixed-window, sliding-window-counter, and token-bucket algorithms with
server-time Lua scripts. Session, idempotency, and cache stores use a single
`ConnectionManager`; Redis Cluster and Sentinel discovery are not included.

## Authentication companions

Auth integrations are separate crates so the default dependency graph does not
include crypto or HTTP client stacks:

```toml
[dependencies]
rustify-auth-jwt = "1.0.0"
rustify-auth-password = "1.0.0"
# optional policy engine
rustify-authz-casbin = "1.0.0"
```

- `rustify` feature `authorization` provides `Principal`, `Authorizer`,
  `Require`, and role/scope/authentication guards. A guard returns 401 when
  no verified principal exists and 403 when a verified principal is not
  allowed.
- `rustify-auth-jwt` validates compact JWTs against static or remote JWKS
  with `jsonwebtoken` (aws-lc-rs) and `reqwest`/rustls. Configure issuer,
  audience, algorithm allowlist, token-size cap, and JWKS cache/refresh
  settings, then register `JwtAuthentication` before authorization guards.
  The middleware inserts `VerifiedJwt` and `Principal` into request
  extensions. Embedded `jwk`/`jku` headers are rejected; remote JWKS requires
  HTTPS by default. The optional `oidc` feature (`openidconnect`) adds
  `OidcVerifier` for provider discovery and ID-token validation with optional
  nonce checking; `JwtAuthentication::from_verifier` accepts either verifier
  through the `TokenVerifier` trait.
- `rustify-auth-password` provides Argon2id hashing and verification with
  PHC strings, random salts, OWASP baseline parameters, blocking-pool async
  helpers, rehash detection, and a bounded input length.
- `rustify-authz-casbin` adapts an application-owned Apache Casbin
  `Enforcer` to `Authorizer` using `(subject, route template or path,
  method)`. Policy loading and updates remain application-owned.

Generic JWT/JWKS validation supports tokens issued by OIDC providers. The
`oidc` feature validates ID tokens via provider discovery but does not
implement interactive OAuth/OIDC login or an authorization server; use an
established provider.

## Tracing and OpenTelemetry

`App::with_tracing(TracingConfig::new())` opens a `rustify.request` tracing
span and emits a completion event containing method, path, request id, status,
and latency. Enable `otel` for metrics and attach a tracing subscriber (for
example `tracing-opentelemetry`) when OpenTelemetry spans are desired. Rustify
does not install a subscriber or bundle an OpenTelemetry SDK/exporter.
