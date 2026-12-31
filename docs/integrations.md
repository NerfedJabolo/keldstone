# Official integrations

The main Keldstone crate stays lean. Separate opt-in crates provide official SQLx,
template-engine, and Redis integrations.

Use [which crate do I use?](which-crate.md) to select a crate and
[middleware ordering and placement](middleware-ordering.md) before wiring
session, JWT, API-key, organization, or tenancy layers.

## SQLx

```toml
[dependencies]
keldstone-sqlx = "1.4.0"
sqlx = { version = "0.9", default-features = false, features = ["runtime-tokio", "postgres"] }
```

`keldstone-sqlx` exposes a generic `Database<DB>` wrapper over
`sqlx::Pool<DB>`:

```rust
use keldstone::{App, Ctx, Json};
use keldstone_sqlx::{Database, DbError};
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

### Statement and slow-statement logging

The optional `telemetry` feature configures SQLx's built-in statement logging
without adding query spans or changing query execution:

```toml
keldstone-sqlx = { version = "1.4.0", features = ["telemetry"] }
```

```rust
use std::str::FromStr;
use std::time::Duration;

use keldstone_sqlx::{
    SqlxStatementLogging, StatementLogLevel, configure_statement_logging,
};

let logging = SqlxStatementLogging::default()
    .with_statement_level(StatementLogLevel::Debug)
    .with_slow_statement_level(StatementLogLevel::Warn, Duration::from_millis(250));
let options = configure_statement_logging(
    sqlx::sqlite::SqliteConnectOptions::from_str("sqlite://app.db")?,
    &logging,
);
```

The helper accepts `sqlx::sqlite::SqliteConnectOptions`,
`sqlx::postgres::PgConnectOptions`,
`sqlx::mysql::MySqlConnectOptions`, or any other `sqlx::ConnectOptions`. Pass
the returned options to the driver's `connect_with` before creating a pool or
connection. `SqlxStatementLogging::default()` and `disabled()` set both SQLx
levels to `Off`; statement and slow-statement levels are independent. The
helper does not install a logger, inject spans, or change query execution.

SQLx 0.9.1's query logger includes SQL text/summary, rows affected, rows
returned, elapsed time, and the slow threshold; its events do not include bound
argument values. That is SQLx 0.9.1 behavior, not a redaction guarantee. Keep
secrets out of SQL literals and interpolated SQL, avoid `Debug`-formatting SQLx
`ConnectOptions` (driver options can include credentials), and review log
redaction, access, and retention before enabling logs. SQLx 0.9 emits these
events through `tracing` at target `sqlx::query` and checks the `log` facade;
the subscriber or logger must enable that target at the configured level. With
`keldstone-telemetry`, set `RUST_LOG=info,sqlx::query=debug` (or `=warn` for slow
events); `keldstone_sqlx::SQLX_QUERY_LOG_TARGET` carries the target string. See
the [`keldstone-sqlx` README](../crates/keldstone-sqlx/README.md#statement-logging)
for driver examples and the privacy checklist.

### Query spans and pool readiness

The opt-in `spans` feature adds explicit SQLx query instrumentation:
`QuerySpan` (an RAII guard) and `trace_query` (a future wrapper) record a
caller-supplied `operation` and `target`, optional `db_system`, duration, a
`row_count_class` bucket, a safe `error_class`, and an `outcome`. SQLx has no
global per-query interception hook, so the crate does not wrap query builders
or install automatic spans; instrument only the call sites you choose. Spans
never accept SQL text, bound parameters, credentials, or error messages. Use
static low-cardinality labels without secrets or identifiers, and control
retention through the application's tracing subscriber/exporter. If SQLx
statement logging is enabled separately, its own events can be parented to a
`trace_query` span and may contain SQL text; the `spans` feature never enables
statement logging.

The opt-in `readiness` feature adds `PoolSaturation::from_pool` and
`check_pool_readiness`. The helper reports pool counts, a saturation state, and
a safe classified error; it waits a short grace window for just-returned
connections before declaring saturation and skips the `SELECT 1` probe when the
pool is still at or above the configured saturation threshold. A delayed
connection return is especially common on a `max_connections(1)` SQLite pool;
if the connection is genuinely held, the result remains `Saturated`. It does
not change pool
configuration, start a background probe, or register a health check. Call it
from `keldstone::Health::check_async` with an async timeout when it should
drive readiness. See the [`keldstone-sqlx`
README](../crates/keldstone-sqlx/README.md#query-spans) for the API and
redaction guidance.

### Allowlisted sorting and filtering

`keldstone-sqlx` also provides unconditional (no Cargo feature) helpers for
list queries. `SortPolicy`/`SortParams` parse the `sort` and `order` query
inputs into an allowlisted `ORDER BY`: `sort` is a comma-separated field list
with optional `-`/`+` prefixes, and `order` supplies the default `asc`/`desc`
direction. `FilterPolicy` parses decoded `field` or `field[op]` query pairs
into a `WHERE` fragment, with `eq`, `ne`, `gt`, `gte`, `lt`, and `lte`
operators allowed per field. Filter values are always bound as strings; the
field names and operators allowed are fixed in the policy. The parsed
`Sort`/`Filter` values append fragments to an application-owned
`sqlx::QueryBuilder` and compose with `Pagination`/`Page` and
`CursorParams`/`CursorPage` (the base query, keyset predicate, and
`LIMIT`/`OFFSET` stay application-owned). Unlisted fields, disallowed
operators, or malformed input return `QueryError`, whose static message is safe
for a client response. See the [`keldstone-sqlx`
README](../crates/keldstone-sqlx/README.md#allowlisted-sort-and-filter-queries)
for the API, input limits, and parameter-type caveats.

### Sessions

Enable the optional `sessions` feature to use `SqlxSessionStore`. It stores
sessions in the fixed `keldstone_sessions` table and supports SQLite, PostgreSQL,
and MySQL placeholder styles:

```toml
keldstone-sqlx = { version = "1.4.0", features = ["sessions"] }
```

Create the table during application migration (applications own the schema):

```sql
CREATE TABLE IF NOT EXISTS keldstone_sessions (
  id VARCHAR(255) PRIMARY KEY NOT NULL,
  data TEXT NOT NULL,
  expires_at BIGINT NOT NULL
);
-- Optional for cleanup/index scans:
CREATE INDEX IF NOT EXISTS keldstone_sessions_expires_at
  ON keldstone_sessions (expires_at);
```

`keldstone_sqlx::CREATE_SESSIONS_TABLE_SQL` carries the table DDL for use in a
migration or test. Then wire the store into sessions:

```rust
use keldstone::sessions::{Key, Sessions};
use keldstone_sqlx::SqlxSessionStore;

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

When injecting a clock into `Sessions::with_clock(clock)`, pass the same clock
to `SqlxSessionStore::with_clock(clock)` so middleware and store expiry agree.
The same pairing applies to `Idempotency::with_clock(clock)` and
`SqlxIdempotencyStore::with_clock(clock)`.

PostgreSQL and MySQL integration tests are feature-gated and skip without a URL:

```sh
KELDSTONE_TEST_POSTGRES_URL=postgres://user:pass@localhost/db \
  cargo test -p keldstone-sqlx --features sessions,postgres --test drivers
KELDSTONE_TEST_MYSQL_URL=mysql://user:pass@localhost/db \
  cargo test -p keldstone-sqlx --features sessions,mysql --test drivers
```

```sh
cargo run -p keldstone-sqlx --example sqlite --features sqlite
```

The CLI `full` starter combines this wrapper with Askama and one migration:

```sh
keldstone new my-app --template full
```

## ACME certificates

The optional `keldstone-acme` crate is an experimental HTTP-01 ACME companion.
It uses the maintained `instant-acme` client, integrates with the native
`CertificateReloader` from `keldstone`/`keldstone-http`, and does not add ACME to
the core or default dependency graph. Use
`AcmeConfig::root_certificate_file(path)` to trust a private or test ACME CA such
as Pebble; public ACME providers use the platform trust store by default:

```toml
keldstone-acme = "1.4.0"
```

```rust
use keldstone::{App, CertificateReloader, TlsConfig, TransportConfig};
use keldstone_acme::{Acme, AcmeConfig, HTTP01_ROUTE, LetsEncrypt};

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
`crates/keldstone-acme/tests/pebble.rs` test at its directory, root CA, and
HTTP-01 listener. Pebble validates HTTP-01 on port 5002 by default:

```sh
export KELDSTONE_TEST_PEBBLE_DIRECTORY=https://localhost:14000/dir
export KELDSTONE_TEST_PEBBLE_ROOT=/path/to/pebble-root.pem
export KELDSTONE_TEST_ACME_DOMAIN=localhost
export KELDSTONE_TEST_ACME_BIND=0.0.0.0:5002
cargo test -p keldstone-acme --test pebble -- --nocapture
```

The test skips unless `KELDSTONE_TEST_PEBBLE_DIRECTORY` is set. It starts the
Keldstone challenge server, runs `Acme::provision`, and requires the returned
certificate and key to be non-empty. Use Pebble's `/roots/0` management endpoint
to obtain the root certificate, and configure the challenge domain to resolve to
the host running the test.

## Templates

```toml
[dependencies]
keldstone-templates = { version = "1.4.0", features = ["askama"] }
# or features = ["minijinja"]
askama = "0.15" # required when using the askama wrapper
```

### Askama

```rust
use keldstone_templates::Askama;

#[derive(askama::Template)]
#[template(source = "<h1>Hello {{ name }}</h1>", ext = "html")]
struct Hello {
    name: &'static str,
}

async fn page(_ctx: keldstone::Ctx<(), ()>) -> Askama<Hello> {
    Askama(Hello { name: "Keldstone" })
}
```

`Askama<T>` implements `IntoResponse` and returns an HTML response.

### MiniJinja

```rust
use keldstone_templates::Templates;

let mut templates = Templates::new();
templates.add_template("hello", "<h1>Hello {{ name }}</h1>")?;
let html = templates.render("hello", serde_json::json!({"name": "Keldstone"}))?;
```

`Templates::add_template` accepts static names/sources in this release.
Rendering returns `keldstone::Html<String>`; rendering failures become a safe
500 Problem Details response if returned as `TemplateError`.

Both engines are thin response integrations. Template loading/reloading,
asset hashing, minification, and cache headers remain application or reverse
proxy concerns.

## Redis stores

```toml
[dependencies]
keldstone-redis = "1.4.0"
```

The crate enables both the `sessions` and `rate-limit` features by default and
uses one `redis::aio::ConnectionManager` per store; select either feature with
`default-features = false` when only one store is needed:

```rust
use keldstone::sessions::{Key, Sessions};
use keldstone::RateLimit;
use keldstone_redis::{RedisRateLimitStore, RedisSessionStore};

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
keldstone-redis = { version = "1.4.0", default-features = false, features = ["idempotency", "response-cache"] }
```

`RedisIdempotencyStore` implements the `IdempotencyStore` claim/complete/abort
protocol with atomic Lua transitions and in-progress leases.
`RedisResponseCacheStore` implements `ResponseCacheStore` and stores the
uncompressed response snapshot with a TTL. The rate-limit store implements
fixed-window, sliding-window-counter, and token-bucket algorithms with
server-time Lua scripts. The opt-in `auth-lockout` feature adds
`RedisLoginLockoutStore`, a shared `LoginLockoutStore` for
`keldstone-auth-session`'s per-account throttle. It persists failure counters
keyed by the opaque account hash, stores no raw email address, and surfaces
Redis or malformed-record errors as safe internal auth errors with no
in-memory fallback. Session, idempotency, lockout, and cache stores use a
single `ConnectionManager`; Redis Cluster and Sentinel discovery are not
included, and all stores require a shared prefix/semantics across replicas.

`keldstone-cache` also has an opt-in Redis cache-fill coordinator,
`RedisSingleflight`, for cross-instance singleflight with fenced publication.
It is a cache-fill lease rather than a general-purpose distributed lock, and it
targets the same standalone Redis deployment. See [cache, singleflight, and
leases](recipes.md#cache-singleflight-and-leases) and the
[`keldstone-cache` README](../crates/keldstone-cache/README.md#distributed-singleflight-redis-feature).

## Authentication companions

Auth integrations are separate crates so the default dependency graph does not
include crypto or HTTP client stacks:

```toml
[dependencies]
keldstone-auth-jwt = "1.4.0"
keldstone-auth-password = "1.4.0"
# optional policy engine
keldstone-authz-casbin = "1.4.0"
```

- `keldstone` feature `authorization` provides `Principal`, `Authorizer`,
  `Require`, and role/scope/authentication guards. A guard returns 401 when
  no verified principal exists and 403 when a verified principal is not
  allowed.
- `keldstone-auth-jwt` validates compact JWTs against static or remote JWKS
  with `jsonwebtoken` (aws-lc-rs) and `reqwest`/rustls. Configure issuer,
  audience, algorithm allowlist, token-size cap, and JWKS cache/refresh
  settings, then register `JwtAuthentication` before authorization guards.
  The middleware inserts `VerifiedJwt` and `Principal` into request
  extensions. Embedded `jwk`/`jku` headers are rejected; remote JWKS requires
  HTTPS and public addresses by default. The optional `oidc` feature
  (`openidconnect`) adds
  `OidcVerifier` for provider discovery and ID-token validation with optional
  nonce checking, applying the same HTTPS/public-address policy to the issuer
  and discovered endpoints; `JwtAuthentication::from_verifier` accepts either verifier
  through the `TokenVerifier` trait.
- `keldstone-auth-password` provides Argon2id hashing and verification with
  PHC strings, random salts, OWASP baseline parameters, blocking-pool async
  helpers, rehash detection, and a bounded input length.
- `keldstone-authz-casbin` adapts an application-owned Apache Casbin
  `Enforcer` to `Authorizer` using `(subject, route template or path,
  method)`. Policy loading and updates remain application-owned.

Generic JWT/JWKS validation supports tokens issued by OIDC providers. The
`oidc` feature validates ID tokens via provider discovery but does not
implement interactive OAuth/OIDC login or an authorization server. Interactive
login comes from the separate session-auth companions below, not from the JWT
verifier.

### Session accounts and email flows

`keldstone-auth-session` adds the account lifecycle on top of Keldstone sessions,
cookies, `Principal`, Argon2id, and the optional mail/jobs crates:

```toml
keldstone-auth-session = { version = "1.4.0", features = ["mail"] }
keldstone-auth-sqlx = { version = "1.4.0", features = ["sqlite"] }
```

Implement `AuthStore` for application tables or use
`keldstone-auth-sqlx::SqlxAuthStore`. `AuthService` provides registration,
password login, email verification, password reset, magic links, remember-me
tokens, and per-user session revocation. `AuthRouter` mounts JSON endpoints
under `/auth` by default; `AuthLayer` loads the session user and remember-me
cookie into typed `CurrentUser` and `Principal` extensions.

Install layers in order: `CookieManager`, `Sessions`, then `AuthLayer`, and
mount `AuthRouter`. Session regeneration (`Session::regenerate()`) invalidates
the old session id and issues a new cookie. The ordering and failure modes are
summarized in
[middleware ordering and placement](middleware-ordering.md#session-accounts).
Set session and cookie keys from
secret configuration in production; the full starter uses development keys and
an in-memory session store. Email delivery uses the `AuthMailer` trait, with
`MailAuthMailer` available behind the `mail` feature; `keldstone-auth-ui` provides
embedded HTML pages when needed, and no authentication token is logged.

### OAuth/OIDC and passkeys

`keldstone-auth-oauth` provides authorization-code + PKCE login clients for OIDC
discovery providers and explicit-endpoint OAuth2 providers (including a GitHub
preset). `OAuthClient::begin` returns an authorization URL/state and
`complete` returns an `OAuthIdentity`; pending state is bounded in memory and
must be shared or routed to the same replica in multi-node deployments.
Provider endpoints and discovered metadata use a first-party SSRF guard
(HTTPS, public addresses, no redirects or proxies, connection-time DNS
validation) with explicit host/insecure/private-address escapes for local
development IdPs; see the crate README for the exact builder methods.
`OAuthRouter` mounts start/callback routes and calls
`AuthService::external_login`, which creates verified external accounts when
enabled and does not silently link an existing unverified email. Passkey
credential linking remains app-owned and must never silently link unverified
email.

`keldstone-auth-passkey` wraps `webauthn-rs` passkey registration/authentication
ceremonies. It stores pending ceremony state server-side with a TTL, updates
credential counters through an app-owned `PasskeyStore`, and exposes
`MemoryPasskeyStore` for tests. Registration/login route handlers are available
through `PasskeyRouter`; `keldstone-auth-ui` includes browser WebAuthn ceremonies
when `.passkeys(true)` and a matching passkey router prefix are configured.
A successful browser authenticator flow remains operator-verified rather than
CI-browser-tested.

### SAML Web SSO

`keldstone-auth-saml` is the opt-in companion for per-organization
SP-initiated SAML 2.0 Web SSO on `keldstone-auth-session` accounts and
`keldstone-orgs` organizations. It uses the pinned `samael` 0.1.0 dependency
with only the `sp` feature (no SHA-1 or RSA PKCS#1 v1.5 features) and does not
implement XMLDSig, canonicalization, or SAML parsing itself. The default
feature set is a bounded in-memory store; `audit` adds safe `saml.*` events,
and `sqlx` plus `sqlite`/`postgres`/`mysql` add `SqlxSamlStore` and setup
helpers.

```rust
let service = std::sync::Arc::new(
    keldstone_auth_saml::SamlService::new(saml_store, auth, organizations)
        .with_clock(clock),
);
keldstone_auth_saml::SamlRouter::new(std::sync::Arc::clone(&service))
    .success_redirect("/app")
    .mount(&mut app)?;
keldstone_auth_saml::SamlAdminRouter::new(service).mount(&mut app)?;
```

`SamlRouter` mounts `/auth/saml/{connection_id}/start` (HTTP-Redirect
`AuthnRequest`), `/auth/saml/{connection_id}/acs` (form-urlencoded
`SAMLResponse`), and `/auth/saml/{connection_id}/metadata` (unsigned SP
metadata). Start, ACS, and metadata must not be wrapped in authentication
middleware; ACS needs the session middleware. `SamlAdminRouter` mounts
owner/admin-protected connection CRUD, enable/disable, and listing routes under
`/auth/saml/admin`; admin routes require the auth layer to populate
`CurrentUser` and never return stored IdP metadata XML. Register
`SamlOrganizationDeletionGuard` with `OrgService::with_deletion_guard` so
organizations with SAML connections cannot be deleted.

IdP metadata is supplied out of band through the authenticated admin API and is
parsed but never fetched or signature-verified; treat it as trusted
configuration. IdP SSO and ACS URLs must be absolute HTTPS URLs except for
loopback development hosts. Each login creates a one-time RelayState pending
record (only its SHA-256 digest is stored), validates the response against the
stored request id, records the assertion id atomically for replay protection,
and verifies signatures, issuer, audience, destination, recipient, subject
confirmation, status, and assertion validity using samael's default signature
policy and the injected Keldstone clock. A signed Response or signed Assertion
is accepted; `with_require_assertions_signed(true)` additionally requires the
assertion itself to be signed. The verified email must match the configured
email attribute, and any configured domain allowlist. `auto_join` can provision
membership with the configured default role (never `owner`). Account creation
and linking follow `AuthConfig::allow_external_registration` and
`auto_link_verified_email`.

Use a shared `SqlxSamlStore` and synchronized clocks when more than one process
handles requests; a start on one instance and ACS on another works with a
shared store. The slice excludes IdP-initiated SSO, single logout, artifact
binding, ECP, encrypted assertions or NameIDs, SP-signed AuthnRequests,
remote metadata fetching, metadata-signature verification, group/role mapping,
and UI. Pending and replay cleanup is on insert/consume plus
`cleanup_replay()`, and the SQLx pending table has no hard row cap. Rate-limit
the public start/ACS endpoints and see the
[`keldstone-auth-saml` README](../crates/keldstone-auth-saml/README.md) and
[ADR 0059](adr/0059-saml-service-provider.md) for the full security model and
audit actions.

## Pub/sub and presence

`keldstone-pubsub` provides an ephemeral local broker (`PubSub::local`),
cross-node Redis Pub/Sub (`PubSub::redis(url).await`), and PostgreSQL
LISTEN/NOTIFY (`PubSub::postgres(url, prefix).await`). Subscriber queues
are bounded; slow/closed subscribers are dropped instead of growing memory.
`Presence::local` tracks TTL metadata with join/leave diffs and drop guards.
There is no durable message log: use `keldstone-jobs` for durable work.
Optional `bridge-sse`/`bridge-ws` features provide `PubSub::sse(topic)` and
`websocket_bridge(pubsub, topic, request, authorize)`; the WebSocket bridge
requires an explicit authorizer and the SSE response should sit behind normal
application guards. With `presence-redis`, `RedisPresence` shares TTL entries
and join/leave diffs across nodes; `presence-postgres` provides
`PostgresPresence` over a shared table and LISTEN/NOTIFY. Redis and PostgreSQL
subscriptions attempt reconnect with backoff and report state through
`Subscription::status`/`status_receiver`.

## Object storage

`keldstone-storage` provides local and memory drivers with safe key validation,
put/get/head/delete/list, and an optional HMAC-SHA256 signed-upload token
helper (`signed-upload` feature). Signed tokens use a base64url-encoded v2
format; verification enforces expiry and `verify_*` rejects expired tokens.
With `upload-route`, `SignedUploadHandler`
can be mounted as a raw route; it validates `x-keldstone-upload-token`, expiry,
size, and content type before storing the buffered body. Local, memory, and
OpenDAL drivers implement `put_stream`/`get_stream`. The optional
`opendal-cloud` feature adds S3-compatible, GCS, and Azure Blob builders plus
`presign_read`/`presign_write`. `SignedDownloadHandler` serves tokenized
downloads with content type and single-range support, forces
`X-Content-Type-Options: nosniff`, `Content-Disposition: attachment`, and
`Cache-Control: private, no-store` on successful responses, and returns 404 for
missing objects, and `SignedUploadHandler::with_on_upload` runs an async
post-upload hook for enqueueing processing jobs.

## Streaming clients

Declare streaming responses on typed routes with `response_sse::<T>()`,
`response_ndjson::<T>()`, or `response_bytes()`, then export the v4 manifest with
`app.contract_manifest_v4_json()` or `keldstone client --manifest-v4`.
Generated clients return `AsyncIterable<SseEvent<T>>` for SSE (event/id/data)
or `AsyncIterable<T>` for NDJSON; `response_bytes` routes return
`AsyncIterable<Uint8Array>`. `AbortSignal`, headers, query/path inputs, and v2
validations are preserved. No automatic reconnect/retry is added;
manifest v1–v3 remain unchanged. Typed WebSocket upgrade clients and Node
manifest v4 export are outside this response-stream slice and tracked
separately.

## Tracing and OpenTelemetry

`App::with_tracing(TracingConfig::new())` opens a `keldstone.request` tracing
span and emits a completion event containing method, path, request id, status,
and latency. Enable `otel` for metrics and attach a tracing subscriber (for
example `tracing-opentelemetry`) when OpenTelemetry spans are desired. Keldstone
does not install a subscriber or bundle an OpenTelemetry SDK/exporter.

## Background jobs and scheduling

`keldstone-jobs` is an optional companion for durable background work. It is not
part of the default `keldstone` dependency graph. The default feature provides
the in-memory backend used by tests and single-process applications; SQLite is
opt-in:

```toml
[dependencies]
keldstone-jobs = { version = "1.4.0", features = ["sqlite", "cron"] }
```

Define a serializable job and register a typed handler:

```rust
use keldstone_jobs::{Job, JobClient, Worker};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct SendWelcome {
    user_id: String,
}

impl Job for SendWelcome {
    const NAME: &'static str = "send_welcome";
}

async fn run(state: (), jobs: JobClient) {
    let worker = Worker::new(jobs.clone(), state)
        .register::<SendWelcome, _, _>(|_context, job| async move {
            // Application work goes here.
            println!("{}", job.user_id);
            Ok(())
        });
    let _ = worker;
}
```

The worker loop claims jobs with leases and heartbeats, executes handlers with
bounded concurrency, retries with exponential backoff, catches panics, and
drains in-flight work when its shutdown future resolves. Delivery is
at-least-once: handlers must be idempotent. `JobClient` provides get/list,
retry, cancel, and terminal-record purge operations. The optional `cron`
feature adds `Scheduler`, which uses UTC cron expressions and unique slot keys
to avoid duplicate runs across workers. No missed-slot catch-up is promised.
The optional `maintenance` feature adds a `Maintenance` runner for named async
cleanup closures. It never starts work automatically: the application calls
`run_until(shutdown)` or polls `run_due()`. In-process mode executes tasks
directly with no cross-instance deduplication; job-backed mode schedules slots
through `Scheduler`, so runners sharing the backend and registering the same
task names/schedules deduplicate a slot, and a worker on the dedicated
`keldstone_maintenance` queue dispatches each job. Task failures are isolated;
tasks run one at a time and must bound their own work. See the
[`keldstone-jobs` README](../crates/keldstone-jobs/README.md#maintenance-tasks).

`Worker::queue_concurrency(queue, limit)` and
`Worker::queue_rate_limit(queue, max_jobs, interval)` bound one queue across
workers that share backend state (one memory `JobClient`, one SQL database, or
one Redis prefix). Both are claim-time policy, not durable queue configuration:
every worker consuming a limited queue must configure the same limits, because
a worker without them can still claim jobs from that queue and bypass the
limit. The limits combine with `Worker::concurrency`, and each claim counts as
a start, including retries. SQL backends store fixed-window rate state in
`keldstone_jobs_queue_state`; setup helpers create it, and custom migrations
must create it before a worker enables queue rate limits. Redis does not count
pre-existing running jobs toward queue concurrency until they finish or
expire, so avoid enabling the limit on a queue with in-flight jobs during a
rolling upgrade. Limits do not make delivery exactly-once; see the
[`keldstone-jobs` README](../crates/keldstone-jobs/README.md#queue-concurrency-and-rate-limits).

Create the SQLite schema with `setup_sqlite` or the exported DDL constants;
PostgreSQL and MySQL use `setup_postgres` / `setup_mysql` with
`JobClient::postgres` / `JobClient::mysql`; Redis uses
`JobClient::redis(url).await` or `JobClient::redis_with_prefix` and atomic Lua
scripts. The application owns the SQLx pool, Redis URL, and migrations. SQL
backends use the existing SQLx 0.9 family so they do not introduce a second
heavy database client.

For application data plus a job in one database commit, use
`enqueue_in_sqlite_transaction`, `enqueue_in_postgres_transaction`, or
`enqueue_in_mysql_transaction` with the caller-owned SQLx transaction. These
helpers default to system time; when the client and worker use an injected
clock, call the matching `enqueue_in_*_with_clock` helper (for example with
`JobClient::clock()`) so `created_at`, `run_at`, and unique windows agree.
Redis enqueue is not coordinated with SQL transactions.

## Mail and notifications

`keldstone-mail` provides validated messages, bounded attachments, transports,
and optional queued delivery through `keldstone-jobs`:

```toml
keldstone-mail = { version = "1.4.0", features = ["smtp", "jobs"] }
```

`Mailer::send_now` validates and delivers immediately; `send_later` enqueues a
`SendMailJob` whose handler is installed with `register_mail_worker`. Use the
SMTP transport with lettre/rustls, the generic JSON HTTP transport, or the
capture transport for tests. Duplicate mail jobs should be safe for handlers;
mail delivery is at-least-once when queued.

`Mailer` rejects ASCII control characters in subjects, custom header values,
display names, addresses, and attachment filenames; rejects attachment
filenames containing `/`, `\`, or `"`; and requires attachment content types to
parse as MIME media types. Custom `Message::header` pairs are delivered by SMTP
as well as the capture transport, but names reserved for typed fields or
MIME/envelope headers are rejected. Duplicate custom header names are
last-value-wins after `Mailer::prepare`; see the crate README for the exact
ordering and conflict rules.

`keldstone-notify` fans a channel-neutral notification out to email, signed
webhooks, and Slack:

```toml
keldstone-notify = { version = "1.4.0", features = ["email", "webhook", "slack", "jobs"] }
```

Webhook bodies are signed with HMAC-SHA256 and `verify_webhook_signature`
checks the `x-keldstone-signature` value. Notification failures are reported per
fan-out after all configured channels have been attempted. No SMS, inbound
mail, bounce processing, or provider-specific SDK integration is included.

## Developer workflow companions

- `keldstone-stack`: optional `AppContext<C>` with a type-keyed service registry,
  configuration loader integration, feature-gated jobs/mail/storage/panel/SQLx
  helpers, explicit request-scoped `ScopeLayer`/`RequestScope` extensions, the
  optional `housekeeping` bundle for common cleanup handles on a jobs
  `Maintenance` runner, and a `stack` starter template.
- `keldstone-testkit`: temporary directories, service replacement, optional
  in-memory SQLite + migration fixtures, mail capture, and snapshot redaction
  patterns.
- `keldstone-auth-ui`: embedded account pages for the JSON auth routes, including
  verification, reset, magic-link, account views, OAuth provider links, and
  browser passkey ceremonies. Use its `RECOMMENDED_CSP` when `SecurityHeaders`
  runs after the UI.
- `keldstone-webhook`: inbound HMAC-SHA256 verification middleware. Timestamp
  mode signs `"{timestamp}.{body}"` (use `timestamped_signature` in senders),
  enforces tolerance, and keeps a bounded 4,096-entry replay cache.
- `keldstone-telemetry`: tracing/OpenTelemetry initialization (`otel` installs a
  tracer provider/span layer; `otlp`, `otlp-metrics`, and `otlp-logs` add OTLP/
  HTTP trace, metric, and log exporters). Job execution and optional mail sends
  emit safe tracing spans.
- `keldstone-tenancy`: typed tenant extraction middleware; row scoping remains
  application-owned.
- `keldstone-flags`: typed boolean flags from env/file/memory providers without
  runtime reload.

`keldstone-templates` gains an `assets` feature for Vite production manifests and
development-server tags. See the CLI guide for generators, `db`, `explain`,
`contract diff`, `check`, `asyncapi`, and `upgrade`.

`keldstone-sqlx` includes `Pagination`/`Page` helpers alongside migrations and
database transactions. `keldstone-config` resolves `${secret:name}` placeholders
through `EnvSecrets`, `FileSecrets`, `StaticSecrets`, or a `SecretChain`; failed
lookups name only the secret. Authentication emails from `keldstone-auth-session`
now include a small HTML body when a mailer is configured.

`keldstone-config` also exposes `ConfigHandle` with `reload()`/`last_error()` and
an optional polling watcher (`reload` feature); failed reloads keep the last
good value. `keldstone-jobs` transaction enqueue helpers are the recommended
outbox pattern; no second outbox engine is included. `keldstone-mail` exposes an
optional `tracing` feature for an `mail.send` span without message/recipient
fields.

`keldstone-mail` also has an `activity` feature: `Mailer::with_activity` records
bounded summary entries (subject, recipient counts, HTML/attachment flags,
delivery result) for a local panel; message bodies and addresses are never
copied into the activity buffer.

`keldstone-testkit`'s optional `http` feature provides `MockUpstream`, a loopback
server for explicit outbound HTTP tests. Point the application client at
`MockUpstream::base_url()`, queue `MockResponse`s (including fault statuses),
and inspect `requests()` for recorded method/path/query/headers/body. Keldstone
does not own the application's HTTP client, so this is not transparent
interception.

## Database migrations and SeaORM

`keldstone-sqlx` with the `migrate` feature adds `migration_status`,
`verify_migrations`, and `rollback_migrations` alongside `run_migrations`.
SQLx reversible migrations use `*.up.sql`/`*.down.sql`; rollback is explicit and
refuses applied migrations without a down file. `migration_status` reports
applied, pending, dirty, missing, and checksum-mismatch entries; `verify`
rejects dirty/missing/mismatch states. HTTP errors remain safe through
`MigrationError`'s `IntoResponse` implementation.

Generated `db` binaries (full, stack, and fullstack-with-SQLx) expose:

```text
db migrate
db status [--json]
db verify
db rollback <version> --yes
db seed
db reset --yes
```

`keldstone-sqlx` remains the canonical SQL/migration layer. `keldstone-seaorm`
provides an optional wrapper around SeaORM's `DatabaseConnection`, safe
`DbError` mapping, ping/close helpers, and a `keldstone-stack` `seaorm` feature
with `with_seaorm`/`seaorm` accessors. Migrations stay in the SQLx migration
directory; SeaORM entities and queries are application-owned. Diesel remains an
application integration rather than an official adapter.

## Lifecycle and outbox

`keldstone-stack`'s `lifecycle` feature adds ordered `LifecycleHook`s,
`Lifecycle::with_callbacks`, `Lifecycle::readiness()`, and a lightweight
`StackModule` composition trait. Startup runs in registration order, failed
startups stop already-started hooks in reverse, and shutdown attempts all hooks
in reverse and aggregates failures. The `lifecycle` CLI battery wires this into
stack/fullstack `main`; `keldstone-jobs` exposes `WorkerHandle::shutdown` for
worker draining.

`keldstone-jobs` with the `outbox` feature adds `OutboxEvent`,
`OutboxRegistry`, and transactional `enqueue_*_transaction` helpers. The jobs
table is the durable outbox: commit/rollback follows the business transaction,
and the existing worker applies at-least-once delivery, retries, and retention.
The matching `enqueue_*_transaction_with_clock` wrappers take a caller-supplied
clock for timestamp and unique-window fields; the original wrappers keep
system-clock defaults. There is no separate relay or workflow engine; consumers
should deduplicate by `event_id`.

## API keys and audit

`keldstone-auth-api-key` provides issue/verify/revoke/list APIs, in-memory
storage, `ApiKeyLayer` middleware (`x-api-key` or `Authorization: Bearer`),
`ApiKeyPrincipal`, a `ScopeGuard`, and current-user routes at
`/auth/api-keys`. Tokens use `rk_<id>.<secret>` and only a SHA-256 digest of the
high-entropy secret is stored. `keldstone-auth-sqlx`'s `api-keys` feature adds the
fixed SQLx store and setup helpers. The optional `audit` feature records key
issue/revoke and rejected authentication events without key material.

Attach `ApiKeyLayer` to the machine-facing group or route, not globally. It
rejects requests without a key, so it should not be stacked over session routes
and must not run for CORS preflight. See
[middleware ordering and placement](middleware-ordering.md#api-keys-jwt-and-mixed-authentication).

`keldstone-audit` defines safe `AuditEvent`/`AuditSink` types, a bounded memory
sink, `AuditLog`, and optional SQLx storage (`sqlx`, `sqlite`, `postgres`,
`mysql` features). `keldstone-auth-session`'s `audit` feature records safe
registration/login/verification/reset/magic-link/external-login events. Audit
metadata is application-supplied; never put passwords, tokens, cookies, auth
headers, or bodies in it.

## Outbound HTTP client

`keldstone-http-client` is an optional buffered client for service calls:
base URL, default headers, timeouts, response-size limits, JSON/text bodies,
explicit idempotency, bounded retries, and safe errors. Retries are disabled by
default and only apply to idempotent requests (`GET`/`HEAD`/`OPTIONS`/`PUT`/
`DELETE`, or explicit `.idempotent(true)`). Per-request headers replace matching
client defaults instead of being appended. The optional `tracing` feature emits
`http.client.request` spans without headers or bodies. Enable `keldstone-stack`'s
`http-client` feature for `with_http_client`/`http_client` accessors.

The optional `ssrf` feature adds `UrlPolicy` (`public_only`, `allow_host`,
`allow_private`) for blocking loopback/private/link-local/metadata destinations.
With a policy configured, hostnames resolve through the injectable
`DnsResolver` (system resolver by default), every resolved address is
validated, and those exact addresses are pinned into reqwest's connection
resolver. Redirects are followed manually up to `max_redirects` and
revalidated per hop; `https`-to-`http` downgrades are rejected; standard
credential headers are stripped on cross-origin redirects; and environment or
system proxies are disabled. Clients without a policy keep reqwest's default
redirect, DNS, and proxy behavior. The optional `resilience` feature adds a
bounded, per-origin circuit breaker (`CircuitBreakerPolicy::max_origins`,
default 4096). Both are opt-in; `allow_host`/`allow_private` exemptions also
bypass connection-time checks, so keep them narrow. See the
[`keldstone-http-client` README](../crates/keldstone-http-client/README.md) and
[outbound HTTP security](security.md#outbound-http-ssrf-and-circuit-breaking).

## B2B authentication and reliable webhooks

`keldstone-auth-totp` provides RFC 6238 TOTP with encrypted-secret storage
(`TotpCipher`), replay prevention, and single-use recovery codes. Use
`TotpService::{enroll, confirm, verify, recover, disable}`. The optional
`keldstone-auth-totp` `sqlite`/`postgres`/`mysql` features enable
`SqlxTotpStore` and setup helpers; the default store is in-memory.

`keldstone-auth-session` adds per-account login lockout through
`with_login_throttle(store, config)` and an opt-in `StepUpGuard`. Locked and
unknown accounts return the same 429 problem with `Retry-After`; sensitive
routes attach `.guard(service.step_up_guard())`. `keldstone-auth-sqlx` exposes
the `lockout` feature and `SqlxLoginLockoutStore`; `keldstone-redis` exposes
`RedisLoginLockoutStore` behind `auth-lockout` for shared throttling across
replicas.

`keldstone-webhooks` manages customer endpoints and secrets, dispatches events as
jobs, signs `timestamp.body` with `x-keldstone-timestamp`/`x-keldstone-signature`,
and applies SSRF policy by default. Rotation can dual-sign with the previous
secret; failed deliveries retry via jobs, then dead-letter and auto-disable the
endpoint after the configured threshold. Enable its `sqlite`/`postgres`/`mysql`
features for `SqlxWebhookStore` and setup helpers. Enqueue uses the delivery id
as the jobs unique key, and `reconcile_pending_deliveries` is the explicit
bounded sweep for delivery rows left without a job id after a crash or
cancellation. Public and other non-loopback endpoint URLs must use HTTPS;
loopback HTTP is allowed by the scheme rule (and still needs the URL policy),
while plaintext public HTTP requires the explicit
`WebhookDispatcher::allow_insecure_http` opt-in. Deliveries never follow redirects,
and the scheme rule is rechecked at send time. Endpoint creation and deletion
commit the endpoint and its signing secrets together in the built-in stores.
`keldstone-stack`'s optional `housekeeping-webhooks` adapter can schedule
reconciliation with `Housekeeping::webhooks_reconcile(dispatcher)`; without
that or an application scheduler, run the sweep explicitly after restarts and
from a maintenance loop.

## Wave-three ecosystem services

`keldstone-tower` bridges buffered Tower services into Keldstone raw routes or
middleware, and wraps a Keldstone `App` as a Tower service. Both directions bound
request/response bodies, preserve status/headers, and map errors safely;
streaming, WebSockets, gRPC, and trailers are excluded.

`keldstone-flags` keeps static `FlagSet` APIs and adds `FlagStore`/`FlagHandle`
runtime reloads with last-known-good panic isolation. Rules support default
booleans, subject allow/deny lists, and stable percentage rollouts.

`keldstone-cache` provides typed TTL caching with tags/prefix invalidation,
stale-while-revalidate, and per-key singleflight; enable `redis` for explicit
key/tag index storage without request-path scans. With `redis`, the separate
`RedisSingleflight` coordinator and `Cache::get_or_load_distributed` add
cross-instance cache-fill singleflight with fenced publication; this is not a
general lock and does not fence invalidations. `keldstone-lease` provides
fenced leases with memory, PostgreSQL table, and Redis Lua backends, plus
advisory `Lease::is_current` ownership checks; backend errors fail closed, and
downstream writes should record and reject lower fencing tokens.

`keldstone-i18n` negotiates Accept-Language, loads JSON/TOML or in-memory
catalogs, interpolates named placeholders, and inserts locale/I18n extensions.
`keldstone-auth-session` and `keldstone-templates` expose optional `i18n` features
for localized email copy and template translations; default English behavior
is unchanged without them.

## Wave-four operations adapters

Enable `uds` for `App::bind_uds`/`UnixServer` (plain HTTP/1.1, optional TLS/
HTTP2; HTTP/3 is rejected) with explicit socket permissions and cleanup.
Enable `systemd` (which uses `listenfd`) for inherited TCP/Unix stream
listeners via `App::bind_systemd`/`SystemdServer`. The production `in-process`
feature exposes `InProcessClient`/`App::invoke` for buffered pipeline
invocation without a socket.

`keldstone-lambda` maps API Gateway v2 and REST v1 events to the in-process
adapter and back, enforcing body/header limits and safe error responses.
`keldstone-orgs` provides organization/membership/invitation services,
organization rename/delete and ownership-transfer lifecycle operations,
optional memory or SQLx stores (`sqlite`/`postgres`/`mysql` features), audit
hooks, role guards, a deletion guard for companion SSO/SCIM state, and an
explicit tenancy resolver. `keldstone-auth-saml` ships its own deletion guard
for SAML connections.

`websocket-binary` adds codec-driven typed WebSocket routes (JSON or
MessagePack over binary frames) with bounded messages, raw-byte session hooks,
and additive manifest/OpenAPI/AsyncAPI metadata. `keldstone-client-gen` is a
separate Rust/Python client generator/CLI for buffered JSON manifest
v6/OpenAPI 3.1 operations; Rust targets `keldstone-http-client`, while Python
emits a standalone stdlib-only module.

## Wave-one production foundations

`keldstone-trace` validates and formats W3C `traceparent`/`tracestate` values.
Use `TraceContext::headers()` when emitting outbound headers; it omits the
`tracestate` header when absent (the older `header_pairs()` helper is
deprecated for 1.x source compatibility).
With the `otel` feature, Keldstone extracts incoming context into the request
extensions and parents the request span; `keldstone-http-client` and
`keldstone-notify` inject current context into outbound requests. `keldstone-jobs`
stores optional `trace_parent`/`trace_state` fields and restores the parent on
the worker span.

`#[derive(Input)]` supports generic structs and `#[input(crate = "path")]`.
`keldstone-sqlx` exposes `CursorParams`, opaque `Cursor`, `CursorPage`, and
`Serialize`/`Deserialize`/`JsonSchema` `Page<T>`; `Page::total` remains a
native `u64` but uses the `uint53` schema. Keyset SQL remains app-owned.
`keldstone-tenancy` adds header, path, host-subdomain, and principal-claim
resolvers. The `tenancy` feature on `keldstone-sqlx` provides
`begin_tenant_transaction` for Postgres RLS using transaction-local
`set_config`.

`keldstone-clock` provides `SystemClock` and `ManualClock`; API-key, webhook,
auth services, rate limits, core sessions/middleware, idempotency, response
caching, jobs clients/backends/schedulers (including the clock-aware
transactional enqueue helpers), signed storage URL handlers, the in-memory
lease backend, and cache accept explicit clocks or explicit-time seams.
Internal monotonic/protocol timers, entropy, file-system timestamps,
Postgres/Redis lease timing, and the Redis cache store remain exceptions. The
original SQL job transaction enqueue helpers keep their system-clock defaults.
`keldstone-stack`'s `runtime` feature adds
`AppRuntime::serve_until`, which drains HTTP, workers, lifecycle hooks, and
telemetry in order.
