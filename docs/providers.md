# Provider and backend recipes

These are concrete wiring recipes for the official Rust server crates. API
names, Cargo features, and environment variables below were checked against
the crate manifests, source, and guides in this checkout. Pair this page with
the [compatibility matrix](compatibility.md), the [security
checklist](security.md), the [deployment guide](deployment.md), and
[which crate do I use?](which-crate.md).

Keldstone library constructors take a URL, key, or transport as an argument; they
do not read Redis, SMTP, mail-gateway, TLS, or database endpoints from the
environment implicitly. The generated starters read a small set of variables:

| Variable | Read by | Notes |
| --- | --- | --- |
| `KELDSTONE_ADDR` | Generated starter `main`; CLI `doctor` | The starter binds this socket; it is not a framework variable. Default is `127.0.0.1:3000`. |
| `DATABASE_URL` | Full/stack starter SQLx code and generated DB/admin binaries | The full/stack starters use SQLite and default to `sqlite::memory:`; set it to a persistent file for real deployments. PostgreSQL/MySQL applications normally pass their own configured URL to their pool. |
| `KELDSTONE_PUBLIC_URL` | Full starter's `AuthConfig.public_url` | Defaults to `http://127.0.0.1:3000` in generated code. Set the public HTTPS origin in production. |
| `KELDSTONE_SESSION_KEY` | Generated auth wiring | At least 64 ASCII bytes of random key material. Development builds have a clearly marked fallback; release builds require the variable. Use a secret manager and a shared session store in production. |
| `KELDSTONE_SSO_SECRET_KEY` | Generated SSO battery wiring | Exactly 32 ASCII bytes for the SSO client-secret cipher. Development builds have a clearly marked fallback; release builds require the variable. |
| `KELDSTONE_CLIENT_GEN` | `keldstone` CLI | Overrides the TypeScript generator executable. |
| `OTEL_EXPORTER_OTLP_*` | `keldstone-telemetry` | OTLP/HTTP endpoint selection; see [OTLP endpoints](#otlp-endpoints). |
| `RUST_LOG` | `keldstone-telemetry`'s tracing subscriber | `EnvFilter` value; defaults to `info` when absent. A custom subscriber may use something else. |
| `KELDSTONE_REDIS_URL`, `KELDSTONE_TEST_POSTGRES_URL`, `KELDSTONE_TEST_MYSQL_URL`, `KELDSTONE_TEST_PEBBLE_*` | Repository integration tests | Not runtime configuration. |

Example environment for a generated full starter (replace the development
session key before production):

```sh
KELDSTONE_ADDR=127.0.0.1:3000
DATABASE_URL=sqlite://app.db
KELDSTONE_PUBLIC_URL=https://app.example.com
KELDSTONE_SESSION_KEY=replace-with-a-random-secret-of-at-least-64-bytes
```

The `keldstone-config` environment override is opt-in: set an explicit
`ConfigLoader::env_prefix`; there is no default `KELDSTONE__*` prefix. Prefer
`SecretString` for values that must not appear in logs. See the [security
checklist](security.md#secrets-keys-redaction-and-audit).

The Cargo snippets below show provider-specific dependencies; keep your normal
`keldstone` dependency and the core features for the routes and middleware the
application serves.

## SQL setup shared by SQLite, PostgreSQL, and MySQL

All official SQL companions use the SQLx 0.9 family. The application owns the
direct SQLx dependency, pool sizing, driver choice, TLS settings, and
transaction policy. The companion's driver feature selects its own backend;
the direct SQLx dependency must enable the driver (and the runtime) for the
application's own queries. For encrypted database connections, add SQLx's TLS
feature to your direct SQLx dependency; the Keldstone SQLx dependencies request
`runtime-tokio` only. Keep the SQLx major aligned across all companions.

| Companion | SQLite feature | PostgreSQL feature | MySQL feature |
| --- | --- | --- | --- |
| `keldstone-sqlx` | `sqlite` | `postgres` | `mysql` |
| `keldstone-jobs` | `sqlite` | `postgres` | `mysql` |
| `keldstone-auth-sqlx` | `sqlite` | `postgres` | `mysql` |
| `keldstone-auth-totp` | `sqlite` | `postgres` | `mysql` |
| `keldstone-audit` | `sqlite` | `postgres` | `mysql` |
| `keldstone-orgs` | `sqlite` | `postgres` | `mysql` |
| `keldstone-webhooks` | `sqlite` | `postgres` | `mysql` |
| `keldstone-auth-saml` | `sqlite` | `postgres` | `mysql` |
| `keldstone-seaorm` | `sqlite` | `postgres` | `mysql` |
| `keldstone-pubsub` | — | `postgres` (and `presence-postgres`) | — |

`keldstone-sqlx` also has `sessions`, `idempotency`, `migrate`, `tenancy`, and
`telemetry` features, plus `spans` for explicit query spans and `readiness` for
pool saturation/probe helpers; `tenancy` implies `postgres`, `telemetry` adds
opt-in SQLx statement/slow-statement logging, `spans` adds optional `tracing`,
and `readiness` enables `keldstone/health`. `keldstone-auth-sqlx` has `api-keys`
and `lockout` features in addition to the driver features. Driver features in
`keldstone-auth-totp` imply `sqlx`. `keldstone-auth-sqlx` and `keldstone-sqlx` use
runtime-selected placeholder styles, but the driver must still be compiled by
the direct SQLx dependency.

Fixed-schema setup helpers and migration entry points:

| Component | SQLite | PostgreSQL | MySQL |
| --- | --- | --- | --- |
| Jobs | `keldstone_jobs::setup_sqlite` | `keldstone_jobs::setup_postgres` | `keldstone_jobs::setup_mysql` |
| Auth base tables | `keldstone_auth_sqlx::setup_sqlite` | `keldstone_auth_sqlx::setup_postgres` | `keldstone_auth_sqlx::setup_mysql` |
| Auth lockout | `keldstone_auth_sqlx::setup_lockout_sqlite` | `keldstone_auth_sqlx::setup_lockout_postgres` | `keldstone_auth_sqlx::setup_lockout_mysql` (also called by auth setup when `lockout` is enabled) |
| API keys | `keldstone_auth_sqlx::setup_api_keys_sqlite` | `keldstone_auth_sqlx::setup_api_keys_postgres` | `keldstone_auth_sqlx::setup_api_keys_mysql` |
| SAML | `keldstone_auth_saml::setup_sqlite` | `keldstone_auth_saml::setup_postgres` | `keldstone_auth_saml::setup_mysql` |
| TOTP | `keldstone_auth_totp::setup_totp_sqlite` | `keldstone_auth_totp::setup_totp_postgres` | `keldstone_auth_totp::setup_totp_mysql` |
| Audit | `keldstone_audit::setup_audit_sqlite` | `keldstone_audit::setup_audit_postgres` | `keldstone_audit::setup_audit_mysql` |
| Organizations | `keldstone_orgs::setup_sqlite` | `keldstone_orgs::setup_postgres` | `keldstone_orgs::setup_mysql` |
| Customer webhooks | `keldstone_webhooks::setup_sqlite` | `keldstone_webhooks::setup_postgres` | `keldstone_webhooks::setup_mysql` |
| Core sessions (`SqlxSessionStore`) | Add `keldstone_sqlx::CREATE_SESSIONS_TABLE_SQL` to a migration; it has no callable setup helper | Same DDL | Same DDL |
| PostgreSQL leases | — | `LeaseManager::postgres`/`PostgresLeaseBackend::connect` creates the table and sequence; wrapping an app pool requires `POSTGRES_LEASE_TABLE_SQL` and `POSTGRES_LEASE_SEQUENCE_SQL` in migrations | — |

`keldstone-jobs` setup also creates `keldstone_jobs_queue_state` for queue
rate-limit windows; custom migrations that use `Worker::queue_rate_limit` must
create it (`SQLITE_JOBS_QUEUE_STATE_TABLE_SQL`,
`POSTGRES_JOBS_QUEUE_STATE_TABLE_SQL`, and `MYSQL_JOBS_QUEUE_STATE_TABLE_SQL`
carry the DDL).

Application tables belong in your SQLx migration directory. Run
`keldstone_sqlx::run_migrations(&pool, "migrations").await?` as a deploy/admin
step (requires the `migrate` feature). `migration_status`,
`verify_migrations`, and `rollback_migrations` are available with the same
feature; rollback requires a matching down migration. Keldstone does not run
migrations automatically. Run setup helpers once from the same deploy/admin
step rather than competing from every replica at startup. The generated
`db` binary implements the `migrate`, `status`, `verify`, `rollback`, `seed`,
and `reset` workflow; see the [CLI guide](cli.md#diagnostics-and-contract-workflow).
The full starter's startup demo migration is for local development and should
move to that deploy step in production.

### SQLite

```toml
[dependencies]
sqlx = { version = "0.9", default-features = false, features = ["runtime-tokio", "sqlite", "migrate"] }
keldstone-sqlx = { version = "1.5.0", features = ["sqlite", "migrate", "sessions"] }
keldstone-jobs = { version = "1.5.0", features = ["sqlite"] }
keldstone-auth-sqlx = { version = "1.5.0", features = ["sqlite", "lockout", "api-keys"] }
keldstone-auth-session = "1.5.0"
```

```rust
use keldstone::sessions::{Key, Sessions};
use keldstone_auth_session::AuthService;
use keldstone_auth_sqlx::SqlxAuthStore;
use keldstone_jobs::JobClient;
use keldstone_sqlx::{Database, SqlxSessionStore, run_migrations};
use sqlx::sqlite::SqlitePoolOptions;

// `database_url` and `session_key` ([u8; 64]) come from your config/secret store.
let pool = SqlitePoolOptions::new()
    .max_connections(5)
    .connect(database_url)
    .await?;

run_migrations(&pool, "migrations").await?;      // application tables
keldstone_jobs::setup_sqlite(&pool).await?;        // fixed jobs tables
keldstone_auth_sqlx::setup_sqlite(&pool).await?;   // fixed auth tables

let db = Database::new(pool.clone());
let jobs = JobClient::sqlite(pool.clone());
let auth = AuthService::new(SqlxAuthStore::new(pool.clone()));
let sessions = Sessions::new(SqlxSessionStore::new(db), Key::from(&session_key));
```

- Add `CREATE_SESSIONS_TABLE_SQL` (or the equivalent DDL) to a migration before
  wiring `SqlxSessionStore`. Auth's fixed tables are separate from
  `keldstone_sessions`.
- With the `api-keys` feature, call the matching `setup_api_keys_*` helper for
  the API-key table; auth setup does not create it. With `lockout`, the auth
  setup helper creates the lockout table.
- The full/stack starters default to `sqlite::memory:`. The full starter runs
  its demo migration and auth setup at startup; other templates leave schema
  setup to your migration/admin step. Use a file-backed `DATABASE_URL` for
  durable local data and keep migrations in the deploy step.
- SQLite is best suited to a single-host/single-file deployment. SQLite has no
  RLS helper; enforce tenant scoping in application queries or switch to
  PostgreSQL with RLS.
- SeaORM: enable `keldstone-seaorm/sqlite`, build the SeaORM connection, and wrap
  it with `keldstone_seaorm::SeaOrmDatabase::new`. Keep migrations in the SQLx
  path.

### PostgreSQL

```toml
[dependencies]
sqlx = { version = "0.9", default-features = false, features = ["runtime-tokio", "postgres", "migrate", "tls-rustls"] }
keldstone-sqlx = { version = "1.5.0", features = ["postgres", "migrate", "sessions", "tenancy"] }
keldstone-jobs = { version = "1.5.0", features = ["postgres"] }
keldstone-auth-sqlx = { version = "1.5.0", features = ["postgres", "lockout", "api-keys"] }
keldstone-auth-session = "1.5.0"
```

```rust
use keldstone::sessions::{Key, Sessions};
use keldstone_auth_session::AuthService;
use keldstone_auth_sqlx::SqlxAuthStore;
use keldstone_jobs::JobClient;
use keldstone_sqlx::{Database, SqlxSessionStore, run_migrations};
use sqlx::postgres::PgPoolOptions;

// `database_url` and `session_key` ([u8; 64]) come from your config/secret store.
let pool = PgPoolOptions::new()
    .max_connections(10)
    .connect(database_url)
    .await?;

run_migrations(&pool, "migrations").await?;
keldstone_jobs::setup_postgres(&pool).await?;
keldstone_auth_sqlx::setup_postgres(&pool).await?;

let db = Database::new(pool.clone());
let jobs = JobClient::postgres(pool.clone());
let auth = AuthService::new(SqlxAuthStore::new(pool.clone()));
let sessions = Sessions::new(SqlxSessionStore::new(db), Key::from(&session_key));
```

- The example enables `tls-rustls`; use the SQLx TLS feature that matches your
  infrastructure. The Keldstone wrapper does not choose TLS policy.
- Tenant RLS is explicit. Enable `tenancy`, define RLS policies in migrations,
  and start each tenant-scoped transaction with
  `keldstone_sqlx::begin_tenant_transaction(&pool, &tenant)` (from
  `keldstone-tenancy`'s `TenantId`). The helper runs
  `set_config('app.tenant_id', ..., true)` transaction-locally; policies and
  grants remain application-owned. See [tenant/RLS
  guidance](security.md#tenant-organization-and-rls-authorization).
- PostgreSQL leases: `LeaseManager::postgres(&database_url)` connects and
  creates the fixed lease table/sequence with a four-connection pool. To reuse
  the application pool, apply `POSTGRES_LEASE_TABLE_SQL` and
  `POSTGRES_LEASE_SEQUENCE_SQL` in migrations and wrap the pool with
  `PostgresLeaseBackend::new`. Never reset the fence sequence.
- PostgreSQL pub/sub uses LISTEN/NOTIFY (`PubSub::postgres(url, prefix)`); it is
  ephemeral and not a durable queue. The PostgreSQL presence backend ensures its
  table on connect.
- Apply auth, jobs, API-key, TOTP, audit, org, and webhook setup helpers through
  the matching `setup_*` functions during the deploy/admin step.

### MySQL

```toml
[dependencies]
sqlx = { version = "0.9", default-features = false, features = ["runtime-tokio", "mysql", "migrate", "tls-rustls"] }
keldstone-sqlx = { version = "1.5.0", features = ["mysql", "migrate", "sessions"] }
keldstone-jobs = { version = "1.5.0", features = ["mysql"] }
keldstone-auth-sqlx = { version = "1.5.0", features = ["mysql", "lockout", "api-keys"] }
keldstone-auth-session = "1.5.0"
```

```rust
use keldstone::sessions::{Key, Sessions};
use keldstone_auth_session::AuthService;
use keldstone_auth_sqlx::SqlxAuthStore;
use keldstone_jobs::JobClient;
use keldstone_sqlx::{Database, SqlxSessionStore, run_migrations};
use sqlx::mysql::MySqlPoolOptions;

// `database_url` and `session_key` ([u8; 64]) come from your config/secret store.
let pool = MySqlPoolOptions::new()
    .max_connections(10)
    .connect(database_url)
    .await?;

run_migrations(&pool, "migrations").await?;
keldstone_jobs::setup_mysql(&pool).await?;
keldstone_auth_sqlx::setup_mysql(&pool).await?;

let db = Database::new(pool.clone());
let jobs = JobClient::mysql(pool.clone());
let auth = AuthService::new(SqlxAuthStore::new(pool.clone()));
let sessions = Sessions::new(SqlxSessionStore::new(db), Key::from(&session_key));
```

- MySQL has no Keldstone RLS helper. Enforce tenant scoping in queries/authorization
  and test cross-tenant access.
- MySQL does not have the PostgreSQL lease backend; use Redis leases or the
  in-memory backend for single-process coordination only.
- PostgreSQL-only features such as `keldstone-pubsub`'s `postgres`, PostgreSQL
  presence, and the SQLx tenancy helper are not available on MySQL.
- Apply the matching setup helpers for TOTP, audit, organizations, and customer
  webhooks if those companions are used.

## Redis

```toml
[dependencies]
keldstone-redis = { version = "1.5.0", features = ["sessions", "rate-limit", "idempotency", "response-cache", "auth-lockout"] }
keldstone-jobs = { version = "1.5.0", default-features = false, features = ["redis"] }
keldstone-cache = { version = "1.5.0", features = ["redis"] }
keldstone-lease = { version = "1.5.0", default-features = false, features = ["redis"] }
```

```rust
use std::sync::Arc;
use std::time::Duration;
use keldstone::{Idempotency, IdempotencyConfig, RateLimit, ResponseCache, ResponseCacheConfig};
use keldstone::sessions::{Key, Sessions};
use keldstone_cache::{Cache, CacheConfig, RedisCacheStore};
use keldstone_jobs::JobClient;
use keldstone_lease::LeaseManager;
use keldstone_redis::{
    RedisIdempotencyStore, RedisLoginLockoutStore, RedisRateLimitStore,
    RedisResponseCacheStore, RedisSessionStore,
};

// `redis_url` and `session_key` ([u8; 64]) come from your config/secret store.
let sessions = Sessions::new(
    RedisSessionStore::connect(redis_url).await?.prefix("billing"),
    Key::from(&session_key),
);
let limiter = RateLimit::new(100, Duration::from_secs(60))
    .with_store(RedisRateLimitStore::connect(redis_url).await?.prefix("billing"));
let idempotency = Idempotency::new(IdempotencyConfig::new()).with_store(Arc::new(
    RedisIdempotencyStore::connect(redis_url).await?.prefix("billing"),
));
let response_cache = ResponseCache::new(ResponseCacheConfig::new(Duration::from_secs(30)))
    .with_store(Arc::new(
        RedisResponseCacheStore::connect(redis_url).await?.prefix("billing"),
    ));
let login_lockout = RedisLoginLockoutStore::connect(redis_url).await?.prefix("billing");

let cache = Cache::<String>::with_store(
    Arc::new(RedisCacheStore::connect(redis_url, 1024).await?.prefix("billing")),
    CacheConfig::new(Duration::from_secs(60)),
);
let leases = LeaseManager::redis_with_prefix(redis_url, "billing").await?;
let jobs = JobClient::redis_with_prefix(redis_url, "billing").await?;
```

`keldstone-redis` defaults to the `sessions` and `rate-limit` features; use
`default-features = false` when only one store is wanted. Each store's
`prefix(...)` changes its key namespace (the helpers add a trailing `:`).
`ResponseCache` above is the core buffered response cache; `Cache` is the
separate typed cache crate. Pass `login_lockout` to
`AuthService::with_login_throttle`; the auth service owns the lockout policy
and the store persists failure counters keyed by the opaque account hash.

`ResponseCache` does not cache requests carrying credential headers
(`Authorization`, `Cookie`, `Proxy-Authorization`, `x-api-key`, or headers
added with `ResponseCacheConfig::credential_headers`) or a verified `Principal`
unless `cache_authenticated(true)` is enabled. Authenticated caching includes
the credential values and serialized principal in the cache key, so different
API keys, cookies, or users never share an entry. Register authentication
middleware before the cache layer so the `Principal` is visible at lookup; a
principal inserted by a downstream layer is not part of the cache key.

A `HEAD` request that hits a cached `GET` response returns the same
representation headers (`Content-Length`, `Content-Encoding`, `Vary`,
validators, and cache headers) without a body.

| Surface | Behavior when Redis is unavailable |
| --- | --- |
| `RedisSessionStore` | Session store error; the sessions layer maps it to a safe server error. User sessions may be lost on failover without persistence. |
| `RedisRateLimitStore` | Rate-limit store errors fail open; the request proceeds without rate-limit headers. |
| `RedisLoginLockoutStore` | Redis or malformed-record errors become safe internal auth errors; there is no in-memory fallback. |
| `RedisIdempotencyStore` | `Idempotency` returns 503 Problem Details when the store is unavailable. |
| `RedisResponseCacheStore` | Lookups degrade to a cache miss; failed writes are dropped. |
| `keldstone-cache` Redis store | Store errors are returned to the cache caller; configure stale-on-error if that is acceptable. Redis TTLs use real time, so pair Redis with `SystemClock`. Distributed singleflight requires the same database/prefix for cache and coordinator, a durable fence counter, and fails closed on store errors; a failure between the guarded cache write and result publication can leave a committed value whose caller saw an error. |
| `keldstone-jobs` Redis backend | Enqueue/claim/complete errors are returned; Lua scripts provide atomic transitions. No schema is required; the default prefix is `keldstone_jobs`. Queue limits are shared per prefix, so every worker must configure the same limits; pre-existing running jobs are not counted toward queue concurrency until they finish or expire. |
| `keldstone-lease` Redis backend | Acquire/renew/release/inspect errors fail closed; do not run exclusive work if acquire fails. `is_current` is advisory. The fencing counter is a persistent Redis key. |
| `keldstone-pubsub` Redis / `presence-redis` | Subscriptions reconnect with backoff and report degraded status; Redis pub/sub and presence are ephemeral. |

Operational notes:

- The official Redis stores use standalone Redis semantics with one connection
  manager per store. Redis Cluster and Sentinel discovery are not bundled.
  Replicas must use the same prefix and semantics; for queue limits they must
  configure the same limits, and queue limits are claim-time policy rather than
  durable configuration.
- The bundled Redis dependencies enable `tokio-comp` and `connection-manager`
  but no Redis TLS feature. Protect Redis at the network layer or enable a
  Redis TLS feature through your own direct `redis` dependency; the stock
  `connect(...)` helpers do not add one.
- Persist Redis if sessions, idempotency records, rate-limit state, Redis jobs,
  login-lockout records, queue limits, cache singleflight fence/result keys, or
  lease fences must survive a restart/failover. Losing a fence key can reuse
  fencing tokens; losing idempotency records can permit duplicate effects.
- `keldstone-pubsub` also has a local broker and a PostgreSQL LISTEN/NOTIFY
  backend. Pub/sub is not a durable log; use jobs for durable work.
- Seamless reuse: constructors that take an existing `ConnectionManager` let
  you share a connection manager; the URL-based constructors above open one
  per store. See the [Redis store wiring](integrations.md#redis-stores) for the
  store trait and prefix contracts.

## SAML identity providers

`keldstone-auth-saml` is the SP-initiated SAML 2.0 companion. Configure it per
organization; each connection stores the validated IdP metadata, SP entity id,
ACS URL, email attribute, allowed email domains, auto-join policy, and default
role. IdP metadata is supplied out of band through the authenticated admin
routes and is never fetched or signature-verified by Keldstone; treat the
metadata as trusted configuration and review it before enabling the connection.
The metadata must be a bounded `EntityDescriptor` with a valid signing
certificate and an unexpired HTTP-Redirect SSO endpoint. IdP and ACS URLs must
be absolute HTTPS URLs except for loopback development hosts.

Enable `sqlx` plus a driver for a shared `SqlxSamlStore`, or use the default
bounded `MemorySamlStore` for tests/single-process use. `audit` adds safe
`saml.*` events; `SamlRouter` mounts start/ACS/SP-metadata routes under
`/auth/saml`, and `SamlAdminRouter` mounts owner/admin connection management
under `/auth/saml/admin`. Mount the session middleware for ACS, do not wrap
start/ACS/metadata in authentication middleware, and register
`SamlOrganizationDeletionGuard` if organizations can be deleted. Multi-instance
deployments need the shared store and synchronized clocks; start on one
instance and ACS on another works with a shared store. Response/assertion
signature policy, one-time state, replay protection, and account/email policy
are described in [SAML Web SSO](integrations.md#saml-web-sso) and the
[`keldstone-auth-saml` README](../crates/keldstone-auth-saml/README.md).

The slice has no IdP-initiated SSO, single logout, artifact binding, ECP,
encrypted assertions or NameIDs, SP-signed AuthnRequests, SP signing/decryption
keys, remote metadata fetch, metadata-signature verification, group/role
mapping, or UI. It uses the pinned `samael` 0.1.0 `sp` feature only and never
enables SHA-1 or RSA PKCS#1 v1.5.

## Outbound HTTP and webhook egress

Use `keldstone-http-client` with its `ssrf` feature and an explicit `UrlPolicy`
for URLs influenced by users or customers. `public_only()` blocks
loopback/private/link-local/metadata destinations; `allow_host` and
`allow_private` are deliberate exemptions that also apply to connection-time
checks. With a policy configured, hostnames resolve through the injectable
`DnsResolver` (the system resolver by default), every resolved address is
validated, and the validated addresses are pinned into the connector.
Redirects are followed manually up to `max_redirects` and revalidated per hop;
`https`-to-`http` downgrades are rejected; standard credential headers are
stripped on cross-origin redirects; and environment/system proxies are
disabled. That last point matters for deployments that require an egress
proxy: clients without a policy keep reqwest's proxy behavior, but policy
clients connect directly, so use network-level egress controls instead of
relying on a proxy to enforce destination policy. The policy is not an egress
firewall, and the injected resolver is trusted. See [outbound HTTP
security](security.md#outbound-http-ssrf-and-circuit-breaking).

`keldstone-webhooks` constructs its client with `UrlPolicy::public_only()` by
default; use `WebhookConfig::url_policy(...)` or `allow_host(...)` only for
deliberate internal endpoints. Customer webhook endpoints are user-controlled
configuration, so review allowlists and credential headers carefully. Public
and other non-loopback endpoint URLs must use HTTPS; loopback HTTP is accepted
by the scheme rule (subject to the URL policy), and plaintext public HTTP
requires the explicit `WebhookDispatcher::allow_insecure_http` opt-in. Deliveries
do not follow redirects.

## SMTP and HTTP mail

```toml
[dependencies]
keldstone-mail = { version = "1.5.0", features = ["smtp", "jobs", "activity", "tracing"] }
# Or replace smtp with http for a generic JSON mail gateway.
keldstone-jobs = { version = "1.5.0", features = ["sqlite"] } # or postgres/mysql/redis/memory
```

```rust
use keldstone_mail::{Mailer, SmtpConfig, SmtpTransport, SmtpTls};

// `smtp_password` comes from a secret source; use it only at this point of use.
let smtp = SmtpTransport::new(
    SmtpConfig::new("smtp.example.com")
        .port(587)
        .credentials("mailer", smtp_password)
        .tls(SmtpTls::StartTls),
)?;
let mailer = Mailer::new(smtp).with_default_from("no-reply@example.com");
```

HTTP gateway variant:

```rust
use keldstone_mail::{HttpTransport, Mailer};

// `gateway_token` comes from a secret source.
let transport = HttpTransport::new("https://mail-gateway.internal/send")
    .bearer(gateway_token)?;
let mailer = Mailer::new(transport).with_default_from("no-reply@example.com");
```

Queued delivery through jobs:

```rust
use keldstone_jobs::Worker;
use keldstone_mail::register_mail_worker;

let queued_mailer = mailer.clone();
let worker = register_mail_worker(Worker::new(jobs.clone(), state), queued_mailer);
mailer.send_later(&jobs, &message).await?;
```

- `SmtpConfig` defaults to STARTTLS. `SmtpTls::Implicit` is the usual implicit
  TLS mode (for example port 465); `SmtpTls::None` is cleartext and belongs only
  on a trusted network. The password is redacted from its debug output.
- `Mailer::send_now` validates and delivers immediately. `send_later` validates
  and enqueues a `SendMailJob`; the queued path is at-least-once, so duplicate
  deliveries are possible. Register the worker and run it under the normal
  worker shutdown flow.
- The HTTP transport is a generic JSON POST with optional static headers/bearer
  authentication. It is not a provider-specific SDK. It accepts only
  `http`/`https` URLs with a host (`HttpTransport::try_new` validates at
  configuration time), does not follow redirects, and bounds requests to 30
  seconds with a 10-second connect timeout. Use `HttpTransport::timeout` or
  `HttpTransport::client` to adjust those defaults; an injected client owns
  redirect and proxy behavior. A non-success HTTP status, including a redirect,
  becomes a safe mail error containing only the status.
- `MemoryTransport`/the default `memory` feature capture messages for tests and
  single-process use; do not mistake it for a production transport. Message
  bodies and recipient data are sensitive even though `MailActivity` summaries
  exclude bodies and addresses.

## OTLP endpoints

```toml
[dependencies]
keldstone = { version = "1.5.0", features = ["otel"] } # `otel` implies metrics
keldstone-telemetry = { version = "1.5.0", features = ["otlp", "otlp-metrics", "otlp-logs"] }
```

```rust
use keldstone::{App, TracingConfig};
use keldstone_telemetry::Telemetry;

// Keep the returned guard alive until the runtime flushes and shuts down.
let guard = Telemetry::builder("billing")
    .service_version(env!("CARGO_PKG_VERSION"))
    .init()?;
let app = App::new(state).with_tracing(TracingConfig::new());
```

Use either the builder or the environment, not both:

- Endpoint selection per signal is: `Telemetry::otlp_endpoint(...)` (if set),
  then the signal-specific environment variable, then
  `OTEL_EXPORTER_OTLP_ENDPOINT`. The variable names are
  `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT`,
  and `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT`.
- In this release the selected value is passed to the OTLP/HTTP exporter as the
  endpoint. `.otlp_endpoint(...)` applies to **every enabled signal**, so use
  full signal URLs and prefer the signal-specific environment variables when
  enabling more than one exporter. Do not assume the generic variable is
  joined with `/v1/traces`, `/v1/metrics`, or `/v1/logs` by Keldstone.

```sh
# Multi-signal example: full signal endpoints.
OTEL_EXPORTER_OTLP_TRACES_ENDPOINT=http://collector:4318/v1/traces
OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=http://collector:4318/v1/metrics
OTEL_EXPORTER_OTLP_LOGS_ENDPOINT=http://collector:4318/v1/logs
RUST_LOG=info,keldstone=debug
```

For a traces-only exporter, `.otlp_endpoint("http://collector:4318/v1/traces")`
is sufficient. Metrics export interval defaults to 60 seconds and can be set
with `Telemetry::metrics_interval(...)` when `otlp-metrics` is enabled.

- `fmt` is the telemetry default and is also enabled by `otel`/`otlp*`; a build
  with `default-features = false` and none of those features makes `init`
  return an error. OTLP is HTTP (`http-proto`) only; no OTLP/gRPC feature is
  wired.
- Core `otel` extracts/propagates W3C trace context and integrates request
  spans; it does not bundle an SDK or exporter. Add `with_tracing` to emit the
  `keldstone.request` span, and attach the telemetry guard to
  `AppRuntime::with_telemetry` when using ordered shutdown.
- If no endpoint is found for a signal, no exporter is attached for that signal.
- The global tracing subscriber can be initialized once. Invalid exporter
  configuration fails `init`; a collector that is later unreachable does not
  make HTTP requests fail. Export is batched/asynchronous, so shutdown flush
  is the final delivery opportunity. Never put secrets or request bodies in
  span fields. See [tracing and
  OpenTelemetry](integrations.md#tracing-and-opentelemetry) and [ordered
  shutdown](recipes.md#observability-and-ordered-shutdown).

## UDS and systemd socket activation

```toml
[dependencies]
keldstone = { version = "1.5.0", features = ["uds"] }
# For inherited systemd listeners, replace with:
# keldstone = { version = "1.5.0", features = ["systemd"] } # implies uds
```

Direct Unix-domain socket:

```rust
use keldstone::{ServerConfig, UnixBindOptions};

let (server, handle) = app
    .bind_uds_with(
        "/run/keldstone/app.sock",
        ServerConfig::default(),
        UnixBindOptions::new().permissions(0o660),
    )
    .await?;
// Keep `handle` while serving; call handle.shutdown() for a graceful stop.
server.serve().await?;
```

Socket activation:

```rust
use keldstone::ServerConfig;
use keldstone::systemd::ListenFd;

let mut inherited = ListenFd::from_env();
let Some((server, handle)) = app
    .bind_systemd(&mut inherited, ServerConfig::default())
    .await?
else {
    // No inherited descriptors. Check inherited.is_empty() before consuming
    // `app` if the same binary must also support a normal bind fallback.
    return Ok(());
};
// Keep `handle`; call handle.shutdown() for a graceful stop.
server.serve().await?;
```

Example systemd units (unit names are application choices):

```ini
# keldstone-api.socket
[Unit]
Description=Keldstone API socket

[Socket]
ListenStream=127.0.0.1:3000
# For Unix activation use, for example:
# ListenStream=/run/keldstone/app.sock

[Install]
WantedBy=sockets.target
```

```ini
# keldstone-api.service
[Unit]
Description=Keldstone API
Requires=keldstone-api.socket
After=network.target keldstone-api.socket

[Service]
User=keldstone
WorkingDirectory=/opt/keldstone
EnvironmentFile=-/etc/keldstone/env
ExecStart=/opt/keldstone/my-api
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

- The socket unit owns the listener. The service calls `App::bind_systemd`
  instead of the starter's normal `KELDSTONE_ADDR` bind. Do not both bind and
  activate.
- `ListenFd::from_env()` consumes `LISTEN_FDS`/`LISTEN_PID` (and the listenfd
  development extension). Take every listener from one manager. Only TCP and
  Unix stream listeners are supported; UDP/HTTP/3 activation is not.
- Direct UDS binding requires a non-existent path; the default mode is `0660`
  and cleanup is enabled. Cleanup only removes the socket this server created;
  use `cleanup(false)` when a supervisor owns the path. Activated listeners
  never own filesystem cleanup.
- UDS listeners have no IP peer. `TrustedProxies` therefore cannot trust
  forwarded headers, and the default rate-limit key falls back to a shared
  `unknown` key. Provide client identity another way (authenticated principal,
  a trusted local proxy header combined with app checks, or per-key limits)
  instead of assuming an IP is available.
- HTTP/3 is rejected for UDS. TLS and HTTP/2 are available on the same stream
  engine when their features are enabled. See [UDS/systemd
  notes](deployment.md#systemd) and [limitations](limitations.md#transport-and-protocol).

## Lambda

The adapter requires no Cargo feature of its own: `keldstone-lambda` depends on
Keldstone's `in-process` feature. It converts buffered API Gateway HTTP API v2 or
REST proxy v1 events and is not a Lambda runtime.

```toml
[dependencies]
keldstone-lambda = "1.5.0"
# Your Lambda runtime crate supplies the event loop and JSON event value.
```

```rust
use keldstone_lambda::LambdaAdapter;

let adapter = LambdaAdapter::new(app);
let response = adapter
    .invoke_value(event)
    .await
    .unwrap_or_else(|error| error.to_value());
// Return `response` (serde_json::Value) from the Lambda runtime handler.
```

- `LambdaAdapter::new(app).with_limits(LambdaLimits::new())` is available to
  tune the defaults: 6 MiB decoded request and response bodies, 64 KiB header
  bytes, and 256 header fields. Bodies are buffered in both directions; there
  is no response streaming or WebSocket support.
- The in-process request uses the framework's default `http` scheme and
  HTTP/1.1 because API Gateway events do not carry a trustworthy scheme.
  `requestContext` metadata is not forwarded as request extensions. Do not rely
  on client IP for rate limiting; use API Gateway throttling or authenticated
  keys.
- API Gateway supplies query strings differently for HTTP API v2 and REST v1
  (v1 can differ byte-for-byte after re-encoding). Test the event shape you
  deploy. Lambda invocation retries are outside Keldstone: make mutations
  idempotent. See the [Lambda notes](integrations.md#wave-four-operations-adapters).

## Tower

```toml
[dependencies]
keldstone-tower = { version = "1.5.0" }
# Optional version pass-throughs:
# keldstone-tower = { version = "1.5.0", features = ["http2", "http3"] }
```

```rust
use keldstone::App;
use keldstone_tower::TowerRoute;

let mut app = App::new(());
app.post("/mounted").handle_raw(TowerRoute::new(upstream))?;
```

- `TowerRoute` and `TowerMiddleware` forward buffered Tower services into
  Keldstone. `KeldstoneService` exposes an `App` as a Tower service for embedding in
  another Tower/hyper server. The bridge is unary and buffered, with no
  streaming, WebSocket/101, gRPC, or trailer support.
- Request and response body limits default to 1 MiB in each direction and have
  no unbounded mode. Streaming raw requests are rejected with 501; oversized
  bodies fail at the configured boundary; upstream service errors become fixed
  502 Problem Details responses without leaking upstream error text.
- The `http2`/`http3` features only preserve request versions through the
  bridge; they do not turn on streaming transports. See [Tower
  notes](integrations.md#wave-three-ecosystem-services).

## Reverse-proxy and TLS topology

Choose where TLS terminates before choosing features:

| Topology | TLS termination | App-side configuration |
| --- | --- | --- |
| Reverse proxy in front of the app | Proxy | Bind the app to loopback or UDS. Enable core `security`; add `TrustedProxies` for exact proxy IPs/CIDRs. The proxy must overwrite forwarded headers. |
| Direct TLS in the Rust process | App | Enable `tls` (plus `http2` and optionally `http3`). Use `TlsConfig` + `TransportConfig` and `App::bind_transport`; protect certificate/key files. |
| mTLS | Either | Proxy client-cert policy, or `TlsConfig::from_pem_with_client_ca`/`from_reloader_with_client_ca`. |
| HTTP/3 | Proxy that supports it, or app | If in the app: `http3` feature, UDP on the same port, TLS 1.3, and deliberate `Alt-Svc`. |
| Local reverse proxy over UDS | Proxy/front end | App uses `uds`; remember there is no client IP peer for trust/rate-limit decisions. |

App-side reverse-proxy setup:

```rust
let app = App::new(())
    .layer(keldstone::TrustedProxies::loopback())
    .layer(keldstone::SecurityHeaders::new());
```

A minimal Caddy edge (full nginx/Caddy examples are in
[deployment](deployment.md#reverse-proxy-examples)):

```caddyfile
api.example.com {
    reverse_proxy 127.0.0.1:3000
}
```

Direct TLS in-process:

```rust
use std::time::Duration;
use keldstone::{ServerConfig, TlsConfig, TransportConfig};

let tls = TlsConfig::from_pem_files("cert.pem", "key.pem")?;
let transport = TransportConfig::new()
    .tls(tls)
    .handshake_timeout(Duration::from_secs(10));
let (server, handle) = app
    .bind_transport("0.0.0.0:443", ServerConfig::default(), transport)
    .await?;
```

- With a proxy, don't enable `tls` in the app unless you need a second TLS hop.
  Exact proxy trust matters: if the peer is untrusted, `Forwarded`/`X-Forwarded-*`
  are ignored and clients share the proxy's IP for rate limiting; HSTS also
  depends on the resolved HTTPS scheme. Malformed `Forwarded` chains fail
  closed.
- `SecurityHeaders` HSTS is emitted only for HTTPS (direct or trusted forwarded
  scheme). Review `includeSubDomains`. The default `SecurityHeaders` CSP is
  restrictive; adjust it for the docs viewer and panel rather than weakening it
  globally.
- Sessions cookies default to `Secure`; the full starter deliberately disables
  that and uses development keys. Replace those values in real deployments.
- Certificate rotation via `CertificateReloader` affects new connections only.
  ACME (`keldstone-acme`) is experimental HTTP-01 provisioning with no automatic
  renewal scheduler, account store, or port-80 server; see [ACME
  certificates](integrations.md#acme-certificates).
- HTTP/3 needs UDP exposure and TLS 1.3; HTTP/2 clear mode is prior-knowledge
  h2c only. See [HTTP/3 deployment](deployment.md#http3-and-quic).

## Failure-mode summary

| Area | Failure behavior to plan for |
| --- | --- |
| SQL connect/pool | Use the safe `DbError`/`MigrationError` responses; `keldstone-sqlx` `readiness` helpers can drive an async health check without probing a saturated pool. A failed required migration should stop the deploy rather than serve against an unknown schema. |
| SQL setup helpers | Errors are safe application errors; run DDL once in the deploy/admin step. Don't call setup helpers per request or race them from every replica. |
| Redis stores | Rate-limit stores fail open; sessions map store errors to 500; idempotency returns 503; response cache misses/drops; login-lockout errors become safe internal auth errors; jobs/lease/cache errors surface. Protect persistence and monitor availability. |
| Redis leases | If acquire/renew fails, stop the exclusive work. The Redis fence counter must be durable; loss can cause token reuse. |
| Redis cache singleflight | If the fence counter or result state is lost, lease guarantees weaken or callers may re-run the loader. Keep the Redis primary durable; the coordinator is not a general lock. |
| SAML | Invalid metadata, signatures, audience/timing, or replay checks fail closed with safe errors. IdP metadata is trusted out of band and never fetched; replicas need a shared store and synchronized clocks. |
| SMTP/HTTP mail | `send_now` returns a mail error (do not forward provider error details to clients); queued delivery retries through jobs, so duplicates are possible. A missing/disabled mailer leaves auth email flows without delivery. |
| OTLP | Invalid exporter configuration fails telemetry `init`; unreachable collectors do not fail HTTP requests, but batched signals may be delayed/lost. Shutdown flush is the last attempt; keep the guard alive. |
| UDS | Binding fails for an existing path or bad permissions; cleanup only removes a path this server created. There is no HTTP/3. UDS has no client IP for trusted-proxy/rate-limit defaults. |
| systemd activation | No descriptors returns `Ok(None)`; invalid descriptor types return an error; only stream sockets are consumed. UDP/HTTP/3 is not activated. |
| Lambda | Adapter errors map to the Lambda error JSON with `to_value`; limits return safe responses. No streaming/WebSocket, no client IP or event scheme metadata, and Lambda retries require idempotent mutations. |
| Tower | Upstream errors become fixed 502 Problem Details; request/response size limits reject; streaming raw requests are 501. Check both bridge limits and app body limits. |
| TLS | Handshake/certificate errors fail the connection; reload failures keep the previous certificate; established connections retain their handshake certificate. |
| Reverse proxy | Untrusted/missing proxy configuration leaves forwarded headers ignored; malformed `Forwarded` fails closed; HSTS and client-IP limits depend on correct trust and scheme signaling. |
| ACME | Provisioning returns errors for challenge/order failures and removes challenge entries; renewal scheduling, account persistence, port-80 serving, and wildcard HTTP-01 are application-owned. |

For feature-level failure behavior, see [limitations](limitations.md); for the
full operational checklist, see [security](security.md).
