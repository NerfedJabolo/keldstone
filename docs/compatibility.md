# Compatibility and feature matrix

This is the consolidated compatibility reference for the Keldstone 1.5 Rust
crates. It records what each Cargo feature enables, how the official companion
crates compose, and which contract-manifest versions are supported. See the
[1.5.2 roadmap](roadmap-1.5.md). The core `keldstone` default feature set is
empty.

The [stability policy](stability.md) defines the compatibility contract behind
this matrix: Semantic Versioning, feature flags as public API, public-enum
evolution, deprecation windows, MSRV, supported platforms, and security-fix
support.

The public core package is `keldstone` (library target `keldstone`); the
proc-macro package is `keldstone-derive` and the CLI package is
`keldstone-cli` (command `keldstone`). Companion packages keep their
`keldstone-*` names.

Enabling a feature compiles an API or a dependency; it does not install a
middleware, router, session store, or exporter. Security layers still have to
be mounted explicitly. See [batteries](batteries.md), the [framework
guide](framework.md), [limitations](limitations.md), and the [security
checklist](security.md).

Use [which crate do I use?](which-crate.md) to choose between a core feature and
a companion crate, and [middleware ordering and placement](middleware-ordering.md)
to place authentication and tenancy layers.

## Versions, toolchain, and release alignment

Values come from the workspace and crate manifests in this repository.

| Item | Value |
| --- | --- |
| Workspace and crate version | `1.5.2` |
| Rust edition | 2024 |
| MSRV (`rust-version`) | Rust 1.95 (required by OpenDAL 0.60 / current storage stack; SQLx 0.9 and SeaORM 2.0 require 1.94) |
| Toolchain file | `stable` with `rustfmt` and `clippy` |
| License | MIT OR Apache-2.0 |
| Internal path dependencies | Version `1.5.2` |
| Core default features | none |
| Publication order | [release checklist](release.md) |

- All workspace crates inherit the workspace version and MSRV.
- Companion crates depend on the matching `keldstone` release. Use matching
  Keldstone crate versions; mixing a pre-1.0 companion with a 1.0 core is not a
  supported combination.
- The public Rust API is covered by semantic versioning from v1.0; see the
  [stability policy](stability.md) and the
  [framework guide](framework.md#rust-framework-guide-v10). Package and publish
  order, including license/readme packaging, is in the [release
  checklist](release.md). `keldstone-node` and the benchmark crate are
  `publish = false`; the npm packages are released separately. This matrix
  covers the Rust crates.

Shared dependency alignment matters when one application combines companions:

| Shared dependency | Used by | Expected major |
| --- | --- | --- |
| SQLx | `keldstone-sqlx`, `keldstone-auth-sqlx`, `keldstone-auth-saml`, `keldstone-audit`, `keldstone-orgs`, `keldstone-webhooks`, `keldstone-auth-totp`, `keldstone-jobs`, `keldstone-seaorm`, PostgreSQL pub/sub | SQLx 0.9 |
| Redis | `keldstone-redis`, `keldstone-jobs`, `keldstone-cache`, `keldstone-lease`, `keldstone-pubsub` | Redis 0.32 |
| SAML | `keldstone-auth-saml` | samael 0.1.0 (`sp` only) |
| SeaORM | `keldstone-seaorm` | SeaORM 2.0 |
| Reqwest / rustls | `keldstone-http-client`, OAuth/JWT, HTTP mail, core TLS | Reqwest 0.12 / rustls 0.23 |
| OpenTelemetry | `keldstone-telemetry`, core `otel` | 0.31 (tracing-opentelemetry 0.32) |
| Tower / HTTP | `keldstone-tower` | Tower 0.5 / `http` 1 |
| Askama / MiniJinja | `keldstone-templates`, mail templates | Askama 0.15 / MiniJinja 2 |
| WebAuthn / OIDC | `keldstone-auth-passkey`, OAuth/JWT OIDC | webauthn-rs 0.6.3 / openidconnect 4.1 |

A second major of one of these libraries in the same build can duplicate a
large dependency tree. Keep the application's direct SQLx, Redis, and
telemetry versions aligned with the companions it uses.

SQLx 0.9 resolves bundled SQLite through `libsqlite3-sys` 0.40 (SQLite 3.54.1),
which clears RUSTSEC-2026-0459. The SQLx-backed crates' `mysql` features also
enable SQLx's `mysql-rsa` feature so non-TLS MySQL password authentication keeps
the same behavior as with SQLx 0.8; applications that depend on SQLx directly
should enable the matching driver and RSA features on their own dependency.

## Core feature matrix

`keldstone-http` exposes the engine-level names (`tls`, `http2`, `http3`,
`in-process`, `testing`, `uds`, `systemd`). Applications should enable the
corresponding `keldstone` features.

### Transport and runtime

| Feature | Implies | Adds and interactions |
| --- | --- | --- |
| `tls` | `keldstone-http/tls` | Native TLS 1.2/1.3 with `TlsConfig`, PEM files, mutual TLS through a supplied client CA, SNI, and the `CertificateReloader`. TLS is not enabled by default; HTTP/1.1 over TLS works with this feature alone. |
| `http2` | none | HTTP/2 with `Http2Config`. Requires `tls` for ALPN `h2`; without TLS it accepts prior-knowledge h2c only. No HTTP/1.1 `Upgrade: h2c`. |
| `http3` | `tls`, `http2` | QUIC/HTTP/3 on UDP on the listener's TCP port. Requires TLS 1.3. No WebTransport, HTTP/3 extended CONNECT, or server push. QUIC 0-RTT is opt-in for safe methods; `AltSvc` is passive middleware. |
| `in-process` | `keldstone-http/in-process` | Buffered production dispatch through `InProcessClient`/`App::invoke` without a socket, with an opt-in cookie jar. Used by `keldstone-lambda`. |
| `testing` | `in-process` | `TestClient`/`TestServer` test helpers, including case-insensitive header accessors, an opt-in bounded cookie jar, and SSE test streams; `TestServer` also opens typed WebSocket test clients when `websocket` is enabled. Not required at runtime; `batteries` enables it unconditionally. |
| `fuzz` | `static-files`, `private-cookies` | Internal fuzz-target entry points for the standalone fuzz crate; not for production use. |
| `uds` | `keldstone-http/uds` | Unix-domain listeners on Unix through `App::bind_uds`/`UnixServer`, with explicit `UnixBindOptions` permissions and cleanup. HTTP/3 is rejected on UDS. |
| `systemd` | `uds` | Inherited systemd stream listeners through `App::bind_systemd`/`SystemdServer`. TCP and Unix stream sockets are supported; UDP/HTTP/3 activation is not. |
| `request-limits` | none | `ConcurrencyLimit`, `BodyLimit`, and route/pipeline `Timeout` middleware. The engine's global limits and the default 30-second handler timeout already exist without this feature. |

The built-in request-id, CORS, compression (gzip), and tracing layers are core
runtime configuration, not Cargo features. The optional layers above still
have to be attached.

### Bodies, validation, and encoding

| Feature | Implies | Adds and interactions |
| --- | --- | --- |
| `validation` | none | Garde-backed `pattern`, `format` (email/UUID/IP), and nested body validation. Basic numeric/length/`in` constraints work without it. |
| `form` | `multipart` | URL-encoded and multipart typed form bodies. |
| `multipart` | none | Bounded multipart parsing and top-level file fields. Multipart storage uses bounded memory/temp-file spooling. |
| `xml` | none | XML request/response bodies, hardened and bounded. Generated clients and manifest export reject these routes. |
| `yaml` | none | YAML request/response bodies; same contract boundary as XML. |
| `messagepack` | none | MessagePack bodies and codec support; required by `websocket-binary`. Generated TypeScript clients stay JSON-only. |
| `negotiation` | none | `Accepted` extension, `.produces`/`.consumes` route constraints, 406/415 handling, and `Vary: Accept`. Handlers choose the representation. |
| `request-decompression` | none | Bounded gzip/deflate request decoding; removes the decoded `Content-Encoding` from semantic headers. |
| `compression-brotli` | none | Brotli response/streaming compression codec. |
| `compression-zstd` | none | Zstandard response/streaming compression codec. The default buffered policy remains gzip. |

### Web, session, and security features

| Feature | Implies | Adds and interactions |
| --- | --- | --- |
| `static-files` | none | Root-confined static-file handler with ETags, ranges, precompressed siblings, SPA fallback, and opt-in directory listings. |
| `cookies` | none | `CookieManager`/`CookieJar`, signed cookies, and required signing keys for signed operations. |
| `private-cookies` | `cookies` | AES-256-GCM private cookies with separate signing/encryption keys and previous-key rotation. |
| `sessions` | `cookies` | Server-side session middleware, signed session-id cookies, absolute/sliding TTLs, and key rotation. Cookie defaults are `HttpOnly`, `SameSite=Lax`, `Secure`, and a 24-hour absolute TTL. The bundled store is in-process; SQLx/Redis stores are separate. |
| `csrf` | `sessions` | Session-backed CSRF middleware. Unsafe methods require the configured header or an optional buffered form field. Requires `Sessions` outside `Csrf`. |
| `flash` | `sessions` | Bounded one-shot session flash messages. Requires `Sessions` outside `Flash`. |
| `auth` | none | Typed `BearerToken`, `BasicCredentials`, and `ApiKey` inputs with redacted debug output. This is extraction only, not an authentication backend. |
| `authorization` | none | `Principal`, `Authorizer`, `Require`, and role/scope/authentication guards. JWT, API-key, and session companions insert principals. |
| `security` | none | `SecurityHeaders` (restrictive CSP, HSTS on HTTPS, nosniff, frame, referrer, permissions, and COOP policies) and `TrustedProxies`. Both are opt-in middleware. |
| `rate-limit` | `keldstone-clock` | `RateLimit` with fixed-window, sliding-window-counter, and token-bucket algorithms, injectable clock, and custom stores. The default is per-peer/trusted-IP memory limiting; store I/O errors fail open. |
| `response-cache` | none | Buffered response cache with TTL, weak ETags, conditional responses, and a pluggable store. Requests with credential headers (`Authorization`, `Cookie`, `Proxy-Authorization`, `x-api-key`, or configured `credential_headers`) or a verified `Principal` are not cached unless `cache_authenticated(true)` is enabled; then credential values and the principal are part of the cache key. |
| `idempotency` | none | `Idempotency-Key` claim/replay middleware for buffered responses. Memory and Redis stores exist; in-progress, mismatch, and store-unavailable failures are explicit responses. Store keys are versioned SHA-256 hashes; records from earlier colon-delimited releases are not replayed. Dropped requests hold the pending claim for the in-progress lease unless `abort_on_cancel(true)` is enabled. |
| `dev-errors` | none | Loopback-first HTML diagnostics installed by an explicit `with_dev_error_page(...)` call; loopback mode requires a loopback peer and `Host`. Not active merely because the feature is compiled. HTML responses are `no-store` and `nosniff`. |

### Contracts, streaming, and observability

| Feature | Implies | Adds and interactions |
| --- | --- | --- |
| `openapi` | none | OpenAPI 3.1 export and docs viewer/presets. Typed routes only; security schemes come from canonical auth extractors or explicit declarations. |
| `metrics` | none | In-process Prometheus route-template metrics and `serve_metrics`. Not a multi-process aggregation store. |
| `otel` | `metrics` | W3C trace-context integration and request tracing integration. No SDK or exporter is bundled; the application supplies a provider/subscriber. |
| `health` | none | Liveness/readiness handlers with synchronous closures or async checks (per-check timeout). Synchronous helpers do not claim ready while an async check is configured. Used by `keldstone-stack` lifecycle/runtime features. |
| `sse` | none | Server-sent event responses and replay helpers. SSE is skipped by response compression. |
| `streaming-input` | none | Typed NDJSON request streaming. Manifest v5 is required for generated clients. |
| `streaming-response` | none | Typed `NdjsonResponse`/`CsvResponse` streaming helpers; adds the `csv` dependency. Route contracts are `.response_ndjson::<T>()` and `.response_bytes()`. Headers are committed before items are polled, so an item or encoding error aborts the response (including on the first item) instead of producing Problem Details. |
| `websocket` | none | Managed WebSocket sessions over HTTP/1.1/TLS, with typed JSON routes via managed sessions. |
| `websocket-deflate` | `websocket` | Opt-in `permessage-deflate` for managed/typed routes plus the raw `ws-pmd` codecs. Managed defaults remain uncompressed. |
| `websocket-http2` | `websocket`, `http2` | HTTP/2 extended-CONNECT WebSocket transport. HTTP/3 WebSockets remain unsupported. |
| `websocket-binary` | `websocket`, `messagepack` | Binary codec routes for MessagePack/raw binary frames. Generated TypeScript WebSocket clients stay JSON-only. |
| `batteries` | meta-feature | The complete web/transport set described below. |

## What `batteries` includes

`batteries` is one opt-in meta-feature, not a default and not a replacement
for explicit configuration. It expands to:

- **Transport/runtime:** `tls`, `http2`, `http3`, and `testing` (which implies
  `in-process`).
- **Input/encoding:** `validation`, `form` (and therefore `multipart`),
  `negotiation`, `request-decompression`, `compression-brotli`, and
  `compression-zstd`.
- **Web/session/security:** `static-files`, `cookies`, `private-cookies`,
  `sessions`, `csrf`, `flash`, `auth`, `authorization`, `security`,
  `rate-limit`, `response-cache`, and `idempotency`.
- **Contracts/streaming:** `openapi`, `metrics`, `health`, `otel`, `sse`,
  `streaming-input`, `streaming-response`, `multipart`, all four WebSocket features, and
  `request-limits`.
- **Diagnostics:** `dev-errors`.

It does **not** include `uds`, `systemd`, `xml`, or `yaml`. `messagepack` is
enabled indirectly through `websocket-binary`. It does not pull any companion
crate such as SQLx, Redis, jobs, mail, auth stores, or the panel.

Production implications:

- **Dependency surface:** `batteries` compiles HTTP/3/QUIC, TLS, compression
  codecs, OpenTelemetry, validation, WebSocket stacks, and test helpers. If the
  application runs behind a TLS-terminating proxy, those transport features are
  compiled but unused. Prefer individual features where build size or audit
  scope matters.
- **Feature ≠ installation:** it does not install `SecurityHeaders`,
  `TrustedProxies`, sessions, CSRF, rate limits, auth routes, OpenAPI routes, or
  the dev error page. Those remain explicit app/layer/router calls.
- **Testing code in the service build:** `testing` exposes test clients and
  helpers in every build. It does not open test listeners or register routes,
  but the code is compiled. The [production feature guidance](#choose-the-smallest-feature-set)
  below shows the leaner alternative.
- **Development diagnostics:** `dev-errors` is compiled, but its HTML stage is
  active only after `with_dev_error_page(...)`. Keep that opt-in loopback-first
  and avoid mounting it for non-local traffic; JSON and non-loopback error
  responses keep their normal Problem Details shape.
- **Protocol surface:** `http3` exposes UDP/QUIC and requires TLS 1.3. Firewalls,
  load balancers, and `Alt-Svc` publication are deployment-owned. TLS/HTTP/3
  behavior and non-goals are in [limitations](limitations.md#transport-and-protocol).

## Companion crate feature matrix

Every listed crate inherits the workspace version and MSRV. Feature names
below are the actual Cargo features. "Default" means the crate's
`default-features` set.

### Async work, messaging, and webhooks

| Crate | Default | Features and implications | Notes |
| --- | --- | --- | --- |
| `keldstone-jobs` | `memory` | `sqlite`, `postgres`, `mysql` (SQLx backends); `redis` (Lua backend); `cron` (`Scheduler`, UTC cron); `maintenance` (`Maintenance` task runner for named cleanup closures, implies `cron`); `outbox` (typed outbox registry); `otel` (persisted trace fields and trace bridge) | SQL backends need the application to create the jobs schema and own the pool (setup helpers also create `keldstone_jobs_queue_state` for queue rate limits). Redis uses a prefix and no schema. Queue concurrency/rate limits are shared claim-time policy; every worker consuming a limited queue must configure the same limits. Delivery is at-least-once. Opt-in wakeup hints are available for memory and PostgreSQL; polling remains the correctness fallback. Clock injection covers the `*_with_clock` clients, schedulers, maintenance runners, and transactional enqueue helpers; the original `enqueue_in_*_transaction` and `enqueue_*_transaction` helpers keep system-clock defaults. |
| `keldstone-mail` | `memory` | `smtp` (lettre/rustls); `http` (generic JSON POST); `jobs` (queued `SendMailJob` and worker registration); `templates` (MiniJinja mail templates); `tracing` (safe `mail.send` span); `activity` (bounded summaries) | The `memory` transport captures messages for tests. The HTTP transport is provider-agnostic (no provider SDK). Queued delivery requires an application-supplied job client/backend. |
| `keldstone-notify` | none | `email` (adds mail); `webhook` (signed webhooks using `keldstone-webhook` and the shared HTTP client); `slack` (implies `webhook`); `jobs`; `otel` | The job client is still application-owned. Email transport features come from `keldstone-mail`. No SMS or bounce handling. |
| `keldstone-webhooks` | none | `sqlx` plus `sqlite`, `postgres`, or `mysql` for `SqlxWebhookStore` and setup helpers; `audit` for safe admin/retention audit hooks | Memory store is the default. The crate already depends on jobs and the SSRF-enabled HTTP client; outbound URLs use `UrlPolicy::public_only()` by default, non-loopback endpoint URLs require HTTPS unless `WebhookDispatcher::allow_insecure_http` opts in, and deliveries never follow redirects. Optional runtime-configured AES-256-GCM secret encryption/key ring is supported; raw behavior remains the legacy default. Retention/redelivery admin helpers still require application-owned authorization. |
| `keldstone-webhook` | none | No Cargo features | Inbound HMAC-SHA256 verification, optional timestamp mode, and a bounded replay cache. |
| `keldstone-pubsub` | `local`, `presence` | `local`; `presence`; `postgres` (SQLx LISTEN/NOTIFY); `redis` (Redis pub/sub); `presence-postgres` and `presence-redis` (shared presence); `bridge-sse` and `bridge-ws` (adds core Keldstone integration) | Ephemeral pub/sub, not a durable log. Redis/Postgres subscriptions reconnect with state reporting. `bridge-ws` requires HTTP/2 WebSocket support. PostgreSQL backends always use SQLx PostgreSQL. |

### Identity, organizations, and audit

| Crate | Default | Features and implications | Notes |
| --- | --- | --- | --- |
| `keldstone-auth-session` | none | `mail` (auth emails), `audit` (safe auth audit events), `i18n` (localized mail copy) | Pulls core `authorization`, `cookies`, and `sessions`, plus password hashing and clock. Needs an `AuthStore`; SQLx store is separate. |
| `keldstone-auth-sqlx` | none | `sqlite`, `postgres`, `mysql` (fixed-schema stores and setup helpers); `api-keys` (SQLx API-key store); `lockout` (SQLx lockout store/setup) | Pulls `keldstone-auth-session`. Driver features select the setup helpers; the application enables the matching SQLx driver. |
| `keldstone-auth-oauth` | none | No Cargo features | Pulls core `sessions`, `keldstone-auth-session`, and `keldstone-clock`. Authorization-code + PKCE client flows; `.with_clock(...)` controls pending-state TTLs. Pending state is in-process; multi-replica login needs shared state/routing. |
| `keldstone-auth-passkey` | none | No Cargo features | Pulls core `sessions`, `keldstone-auth-session`, and `keldstone-clock`. WebAuthn ceremonies; `.with_clock(...)` controls ceremony TTLs. An app-owned `PasskeyStore`; `MemoryPasskeyStore` is for tests/single process. |
| `keldstone-auth-jwt` | none | `oidc` (provider discovery and ID-token validation through `openidconnect`) | Validates JWTs against static or remote JWKS. Static/remote verification is always included; `oidc` is not interactive login. |
| `keldstone-auth-api-key` | none | `audit` (safe issue/revoke/rejected-auth audit events) | In-memory store by default; SQLx storage comes from `keldstone-auth-sqlx/api-keys`. Only a SHA-256 digest of the high-entropy secret is stored. |
| `keldstone-auth-totp` | none | `sqlx`, `sqlite`, `postgres`, `mysql` (fixed-schema store/setup); driver features imply `sqlx` | Memory store is the default. AES-256-GCM secrets need a caller-managed 32-byte key. |
| `keldstone-auth-sso` | none | `audit`; `sqlx`, `sqlite`, `postgres`, `mysql` (connection and pending-state stores/setup) | Pulls core auth/session plus `keldstone-orgs`; OIDC only. SAML is the separate `keldstone-auth-saml` crate. Wired client secrets use caller-managed AES-256-GCM keys. |
| `keldstone-auth-saml` | none | `audit`; `sqlx`, `sqlite`, `postgres`, `mysql` (connection/pending/replay stores/setup) | Pulls core auth/session plus `keldstone-orgs`; pinned `samael` 0.1.0 with only `sp` (no SHA-1 or RSA PKCS#1 v1.5). SP-initiated Web SSO only; IdP metadata is trusted out of band and never fetched or signature-verified. Multi-instance use needs a shared store and synchronized clocks. |
| `keldstone-scim` | none | `audit`; `sqlx`, `sqlite`, `postgres`, `mysql` (token/user/group stores/setup) | Pulls `keldstone-auth-session` and `keldstone-orgs`. SCIM can grant admin/member roles only; ownership stays app-controlled. |
| `keldstone-auth-password` | none | No Cargo features | Argon2id hashing/verification helpers. |
| `keldstone-auth-ui` | none | No Cargo features | Embedded account pages that call the auth routers; no independent auth backend. |
| `keldstone-authz-casbin` | none | No Cargo features | Pulls core `authorization`; policy loading/updates remain application-owned. |
| `keldstone-orgs` | none | `audit`; `sqlx`, `sqlite`, `postgres`, `mysql` (SQLx store/setup); `tenancy` (tenant resolver integration) | Pulls `keldstone-auth-session` (and its core features). Memory store is the default. Membership is re-checked server-side. |
| `keldstone-audit` | none | `sqlx`; `sqlite`, `postgres`, `mysql` | Bounded memory sink by default; SQLx sink optional. Additive query, retention, and JSONL/CSV export APIs with bounded pages/exports and no tenant column or built-in admin routes. Events carry application-supplied safe metadata only. |
| `keldstone-tenancy` | none | No Cargo features | Pulls core `authorization`. Resolves header/path/subdomain/claim tenant context; it does not set SQL claims by itself. |

### Data, configuration, and state

| Crate | Default | Features and implications | Notes |
| --- | --- | --- | --- |
| `keldstone-sqlx` | none | `sqlite`, `postgres`, `mysql` (driver/test features); `sessions` (core session feature + `SqlxSessionStore`, with opt-in `keldstone-clock`); `idempotency` (core idempotency feature + `SqlxIdempotencyStore`, with opt-in `keldstone-clock`); `migrate` (status/verify/rollback/reporting and read-only startup drift guard); `tenancy` (implies `postgres`, provides `begin_tenant_transaction`); `telemetry` (opt-in SQLx statement/slow-statement logging configuration; adds optional `log`); `spans` (explicit query spans; adds optional `tracing`); `readiness` (pool saturation and probe helpers; adds an optional Tokio timer for the saturation grace window) | Driver features are mainly for tests/examples; the application owns SQLx and migrations. Startup guards inspect `_sqlx_migrations` but never auto-apply. Stored idempotency responses are unencrypted. Statement logging is disabled by default when configured and passes through SQLx's SQL text and row counts without redaction. `spans` does not intercept queries globally; `readiness` waits a brief grace window for returning connections and does not register a health check. The allowlisted `SortPolicy`/`FilterPolicy` helpers are always compiled, not a Cargo feature; they append trusted `ORDER BY`/`WHERE` fragments to a `QueryBuilder` and bind filter values as strings. `Page::total` exports `uint53`. |
| `keldstone-seaorm` | none | `sqlite`, `postgres`, `mysql` (SeaORM driver features) | Adapter over an application-owned SQLx pool. SQLx remains the canonical migration layer. |
| `keldstone-redis` | `sessions`, `rate-limit` | `sessions`; `rate-limit`; `idempotency`; `response-cache`; `auth-lockout` | One `redis::aio::ConnectionManager` per store. Standalone Redis semantics; no Cluster/Sentinel discovery. All stores need a shared prefix/semantics across replicas. |
| `keldstone-cache` | none | `redis` (Redis store, tag/key indexes, `ConnectionManager`, distributed singleflight) | Memory store is the default. Redis invalidation uses explicit indexes, never request-path key scans. Distributed singleflight is an opt-in cache-fill lease, not a general lock or invalidation fence. |
| `keldstone-lease` | `memory` | `memory`; `postgres` (lease table + fence sequence); `redis` (`SET NX PX` + Lua fence counter) | Fenced, expiring coordination leases with advisory `is_current`; backend errors fail closed. Backends need schema/counter preservation and consumers must enforce fencing tokens. |
| `keldstone-storage` | `memory`, `local` | `local`; `memory`; `signed-upload` (HMAC signed tokens); `upload-route` (implies `signed-upload`, adds Keldstone route); `download-route` (implies `signed-upload`, adds Keldstone route); `opendal`; `opendal-cloud` (S3/GCS/Azure builders); `fuzz` (internal fuzz-target entry points; not for production use) | Local-root confinement and token expiry apply. Cloud access is through OpenDAL. |
| `keldstone-config` | none | `reload` (Tokio-based polling reload support) | Layered TOML/environment config, `SecretString` redaction, and optional `ConfigHandle` reload. |
| `keldstone-flags` | none | No Cargo features | In-process runtime flag store/handle with last-known-good behavior. No hosted control plane. |
| `keldstone-i18n` | `json`, `toml` | `json`; `toml` (catalog formats) | No ICU/plural/date engine. |
| `keldstone-stack` | none | `config`; `jobs`; `mail`; `storage`; `panel` (adds Keldstone and panel); `sqlx`; `scope` (adds Keldstone); `http-client`; `lifecycle` (adds Keldstone core health); `runtime` (implies `lifecycle`, adds telemetry handle); `seaorm`; `housekeeping` (umbrella, adds SQLx/SAML/audit/webhooks companions); granular `housekeeping-core`, `housekeeping-sqlx`, `housekeeping-saml`, `housekeeping-audit`, `housekeeping-webhooks` | Service registry/lifecycle/runtime wiring. It does not choose database drivers. `runtime` adds `TelemetryGuard` shutdown support but not `keldstone-telemetry` feature selection such as `fmt`/`otlp`. `housekeeping` only builds tasks; the application must start `keldstone_jobs::Maintenance` with a shutdown future. Webhook retention and the opt-in `webhooks_reconcile` recovery handle are scheduled by the application, never automatically. |
| `keldstone-testkit` | none | `jobs`; `mail`; `sqlite` (adds SQLx + `keldstone-sqlx` migrate); `storage`; `http` (adds core testing and a loopback mock upstream) | Test-only helpers. |
| `keldstone-clock` | none | No Cargo features | `SystemClock`/`ManualClock` used by auth, webhooks, rate limits, sessions, idempotency, response caching, cache, the in-memory lease backend, jobs, signed storage URLs, and tests. Internal timers, entropy, file-system timestamps, Postgres/Redis lease timing, and the Redis cache store remain system-clock exceptions. |

### Transport, adapters, and observability

| Crate | Default | Features and implications | Notes |
| --- | --- | --- | --- |
| `keldstone-http-client` | `rustls` | `rustls` (HTTPS); `tracing`; `otel`; `ssrf` (`UrlPolicy`, DNS resolver, bounded redirects); `resilience` (per-origin circuit breaker); `fuzz` (internal fuzz-target entry points, implies `ssrf`; not for production use) | With `default-features = false` and no TLS feature, use HTTP only. Retries are disabled by default and opt-in. A configured `ssrf` policy validates and pins resolved addresses, follows bounded redirects with per-hop revalidation, rejects `https`-to-`http` downgrades, strips standard credentials cross-origin, and disables environment proxies. Clients without a policy keep reqwest behavior. |
| `keldstone-tower` | none | `http2`; `http3` (implies `http2`) | The features preserve request versions for the buffered bridge; they do not add streaming support. |
| `keldstone-lambda` | none | No Cargo features | The adapter depends on Keldstone with `in-process`. API Gateway v2/REST v1 events only. |
| `keldstone-telemetry` | `fmt` | `fmt`; `otel` (implies `fmt`); `otlp` (implies `otel`); `otlp-metrics` and `otlp-logs` (each imply `otlp`) | OTLP/HTTP traces, metrics, and logs. Without `fmt`, initialization returns an error. No OTLP/gRPC or separate SDK setup. |
| `keldstone-trace` | none | `otel` | W3C Trace Context helpers, plus an OpenTelemetry bridge when requested. |
| `keldstone-templates` | none | `askama`; `minijinja`; `assets` (Vite manifest/dev-tag assets); `i18n` (`TemplateMessages`) | Thin response helpers; template loading/reloading and asset pipelines remain application or reverse-proxy concerns. |
| `keldstone-panel` | `openapi` | `openapi`; `jobs` (read-only job view); `mail` (read-only mail activity view); `metrics` (read-only Prometheus-text endpoint/view from an attached `keldstone::Metrics`); `webhooks` (delivery/endpoint view); `audit` (bounded audit query view); `flags` (flag/rule inspection); `migrations` (async migration-status provider view) | Loopback-only by default with loopback effective-authority enforcement (DNS-rebinding mitigation); optional authorizer/allowed-host policy for remote access. Mount after application routes. Request timeline is metadata-only and not a trace store. Mutations are off by default and require explicit opt-in plus same-origin/CSRF controls. |
| `keldstone-acme` | none | No Cargo features | Pulls core `tls`. Experimental HTTP-01 provisioning and certificate reload integration. |
| `keldstone-webhooks` | none | See the messaging table above | Requires jobs and the SSRF-capable HTTP client. |
| `keldstone-cli` | none | No Cargo features | The `keldstone` binary depends on `serde_json`, `toml_edit` for marker-preserving project edits, `keldstone-core` for the shared route-pattern parser, and the standard library. |
| `keldstone-client-gen` | none | No Cargo features | Client generator for manifest v6 or OpenAPI 3.1; Rust is the default target and a standalone stdlib-only Python module is available via `--language python`. `--skip-unsupported` skips unsupported operations in mixed documents; nullable query/header parameters generate as `Option<T>`. |

No-feature companions—`keldstone-auth-oauth`, `keldstone-auth-passkey`,
`keldstone-auth-password`, `keldstone-auth-ui`, `keldstone-authz-casbin`,
`keldstone-flags`, `keldstone-tenancy`, `keldstone-webhook`, `keldstone-acme`,
`keldstone-lambda`, `keldstone-cli`, `keldstone-client-gen`, and `keldstone-clock`—are
configured through constructors, traits, and application state rather than
Cargo features.

Forced core features are worth remembering when reading a dependency tree:
`keldstone-auth-session` (and the auth companions built on it) enable core
`authorization`, `cookies`, and `sessions`; `keldstone-auth-jwt`,
`keldstone-authz-casbin`, and `keldstone-tenancy` enable `authorization`;
`keldstone-acme` enables `tls`; `keldstone-lambda` enables `in-process`; and
`keldstone-webhooks` pulls `keldstone-jobs` and
`keldstone-http-client` with `ssrf`/`resilience`. This is feature unification, not
automatic routing or middleware installation.

## Contract manifest versions and upgrade expectations

Keldstone exports deterministic contract manifests in versions 1 through 6. The
TypeScript generator/runtime (`keldstone-client`) accepts v1–v6. The separate
Rust/Python client generator (`keldstone-client-gen`) accepts **manifest v6 or
OpenAPI 3.1** only. See the [client guide](client.md) and [CLI guide](cli.md).

| Version | Adds | Compatibility notes |
| --- | --- | --- |
| v1 | Typed path/query/body inputs, schemas, and response contracts | No header/cookie fields, scalar constraints, file fields, streaming metadata, or declared errors. |
| v2 | Header/cookie inputs, field constraints, route summary/description/tags | Starter default. Client-side constraint checks appear when generated from v2. |
| v3 | Multipart file fields | Required for file-bearing routes. Exporting v1/v2 rejects those routes instead of dropping data. |
| v4 | Response framing (`json`, `sse`, `ndjson`, `bytes`) and media metadata | Generated clients can stream SSE/NDJSON/raw-byte responses. |
| v5 | Route `kind`, WebSocket message contracts/subprotocols, and typed NDJSON `requestStream` metadata | Required for WebSocket and typed streaming-request routes. v1–v4 omit those routes. The panel snapshots and exports v5 only. |
| v6 | Declared error responses and route `deprecated`/`sunset`; generated clients can emit per-operation error-status unions | Required for declared error and deprecation metadata. Error bodies stay the shared `ProblemDetails` shape; per-error response schemas are not generated. The Rust/Python client generator requires v6 or OpenAPI 3.1. |

Upgrade expectations:

- Export the newest manifest version needed by the contract. Exporting an older
  version omits newer metadata; some route shapes (files in v1/v2, streaming
  responses before v4, WebSocket/streaming input before v5, declared errors
  before v6) require the newer version.
- Starter exporters default to v2 and expose explicit
  `--manifest-v3`/`--manifest-v4`/`--manifest-v5`/`--manifest-v6` flags; the
  `keldstone client --manifest-vN` selection is explicit. Regenerate
  TypeScript, Rust, and Python clients after changing the export version, and keep
  `--check` in CI.
- `keldstone routes` accepts v1–v6, catalogs, and OpenAPI 3.1. Use `keldstone
  contract diff --fail-on-breaking` and `keldstone check` to catch drift; see the
  [CLI workflow](cli.md#diagnostics-and-contract-workflow).
- v1 and v2 remain supported for existing consumers. The panel is not a v6
  export path; use the application export binary or the CLI when v6 metadata is
  needed.
- Manifest export rejects XML/YAML/MessagePack routes and non-JSON buffered
  response wrappers that generated buffered clients cannot encode/decode. Raw
  routes, raw/text responses, and HEAD/OPTIONS are not generated operations.
  The [client limitations](client.md#what-lowering-accepts-and-rejects) remain
  authoritative.
- TypeScript client generation requires Node.js; manifest export itself is
  Rust-side. The Rust generator is a separate crate/CLI and needs only its own
  dependencies.

## Choose the smallest feature set

Because the default is empty, pick features from the capability instead of
starting with `batteries`. A typical selection map:

| Application shape | Core features to consider |
| --- | --- |
| JSON API behind a TLS-terminating proxy | `validation`, `security`, `health`, `metrics`, `request-limits`, `otel` (only if tracing/OpenTelemetry is used) |
| Direct HTTPS/HTTP/2 ingress | Add `tls`, `http2`; add `http3` only when UDP and TLS 1.3 can be exposed |
| Cookie/session web app | Add `cookies`, `private-cookies`, `sessions`, `csrf`, `flash`, `static-files`, `form`; add `websocket` only if needed |
| Use generated client contracts | Add `openapi` and enable the feature set the application actually exposes; streaming/WebSocket routes need the corresponding core features and manifest v4/v5 |
| Tests only | `testing` (which implies `in-process`) |

A lean, direct-TLS API dependency could look like this:

```toml
[dependencies]
keldstone = { version = "1.5.2", default-features = false, features = [
  "tls", "http2", "security", "health", "metrics",
  "request-limits", "validation",
] }
```

- Add only the features the application uses. Each added feature can add
  optional crates (TLS/QUIC, compression codecs, OpenTelemetry, validation).
- Keep `testing`, `dev-errors`, `http3`, and optional codecs out of the
  production feature list when they are not needed. If you choose `batteries`,
  accept that these are compiled; `dev-errors` still requires an explicit
  installation call.
- Remember that Cargo features unify across a workspace. Inspect the selected
  graph with `cargo tree -e features -i keldstone` (and the same for companion
  crates) before release.
- Enable feature-gated layers and routers explicitly. See the [framework
  layers](framework.md#built-in-application-layers) and [security
  checklist](security.md).

## Known provider and backend caveats

- **SQL:** Keldstone wrappers do not select or connect a driver, schedule
  migrations, or own transaction policy. SQLite is a single-host/single-file
  store; run one migration step, and schedule cleanup such as session retention.
  PostgreSQL RLS is not automatic; use the explicit helper and policies.
- **Redis:** Official stores use standalone Redis semantics and a connection
  manager; Redis Cluster and Sentinel discovery are not bundled. Rate-limit
  store failures fail open; session failures map to a safe server error;
  idempotency failures return 503; response-cache errors degrade to a miss;
  lockout store failures surface as safe internal auth errors. Redis persistence
  is required if sessions, idempotency, rate-limit or lockout state, jobs and
  queue limits, cache singleflight fences, or lease fences must survive a
  restart. The opt-in cache singleflight coordinator is a cache-fill lease, not
  a general lock, and its failure window can leave a committed cache value
  without a published follower result.
- **SQL pub/sub and presence:** The pub/sub PostgreSQL backend uses
  LISTEN/NOTIFY and presence shares a table. It is ephemeral and not a durable
  queue.
- **SQL-backed companion schemas:** `keldstone-auth-sqlx`, `keldstone-audit`,
  `keldstone-orgs`, `keldstone-webhooks`, `keldstone-auth-totp`,
  `keldstone-auth-saml`, and `keldstone-jobs` expose fixed-schema setup helpers
  and tables. Jobs setup also covers the queue-state table used by queue rate
  limits. Apply them once in the deploy/admin step; replicas should not race
  DDL.
- **Redis leases and PostgreSQL fences:** Redis fencing tokens use a persistent
  counter under the prefix; PostgreSQL uses a sequence. The cache singleflight
  fence counter is also persistent Redis state. Do not reset/restore any of
  these below tokens already enforced downstream. See [lease
  recipes](recipes.md#cache-singleflight-and-leases).
- **Identity stores:** In-memory stores are for tests and single-process
  operation. OAuth pending state is in-memory; passkey pending state uses an
  app-owned store; TOTP cipher keys need a caller-managed 32-byte secret with
  no rotation API. SAML uses memory or SQLx stores; its IdP metadata is trusted
  out of band and never fetched or signature-verified, and replicas need shared
  state and synchronized clocks. Webhook signing secrets are unencrypted at rest
  in SQL stores.
- **Webhooks and outbound HTTP:** Customer-webhook records and delivery jobs
  are at-least-once, retries end in dead-letter/auto-disable, and default URL
  policy blocks private/loopback/link-local/metadata destinations. With a policy
  configured, resolved addresses are validated and pinned, redirects are
  bounded and revalidated per hop, and standard credentials are stripped
  cross-origin; `allow_host`/`allow_private` exemptions also skip
  connection-time checks, and the policy is not an egress firewall. The
  optional circuit breaker is per-origin and not enabled by default.
- **Mail:** SMTP uses lettre/rustls; the `StartTls`, `Implicit`, and `None`
  modes are explicit, and cleartext SMTP is only for trusted networks. The HTTP
  transport is a generic JSON POST, not a provider SDK. Queued mail is
  at-least-once.
- **Telemetry:** OTLP export is HTTP only. `keldstone-telemetry` requires its
  `fmt` or `otlp*` features to initialize, exports batch signals, and flushes
  on guard shutdown. The core `otel` feature does not install an SDK or
  exporter. See the [provider recipes](providers.md#otlp-endpoints).
- **Transports/adapters:** HTTP/2 cleartext is prior-knowledge h2c only; HTTP/3
  needs TLS 1.3 and UDP and supports no WebTransport/server push/HTTP/3
  WebSockets. UDS/systemd activation is stream-only. Lambda and Tower bridges
  are buffered and have fixed limits; WebSockets, streaming, gRPC, and trailers
  are outside the bridges.
- **Storage and UI:** Local/memory storage is the default; cloud drivers are
  OpenDAL features. The panel is loopback-only by default, mounts after routes,
  snapshots the catalog, and has no request proxy. Its CSP, the default
  `SecurityHeaders` CSP, and OpenAPI docs presets may need explicit allowances.
- **Node adapter:** The Node adapter is a separate surface with its own
  release/versioning and limitations. Rust features and this matrix do not
  automatically enable Node features; see [the Node guide](node-adapter.md) and
  [limitations](limitations.md#node-adapter).

For concrete setup code and provider failure modes, continue with the
[provider recipes](providers.md). For the operational and security checklist,
use [security](security.md).
