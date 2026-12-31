# Batteries and feature reference

Keldstone keeps the HTTP core small and ships application capabilities as
feature-gated core modules and official companion crates. This guide is the
capability map: check here before writing authentication, job, cache, lease,
feature-flag, webhook, storage, translation, or client plumbing yourself.

The published core package is `keldstone` (library crate `keldstone`);
its proc-macro package is `keldstone-derive` and its CLI package is
`keldstone-cli` (command `keldstone`). The other companion packages keep
their `keldstone-*` names.

- Core facade: [keldstone](../crates/keldstone)
- Batteries quick-start: [README](../README.md)
- Choose between look-alike crates: [which crate do I use?](which-crate.md)
- Place auth, API-key, and organization layers: [middleware ordering and placement](middleware-ordering.md)
- Wiring details and examples: [integrations](integrations.md)
- End-to-end product shapes: [recipes](recipes.md)
- Billing and subscription entitlements: [billing](billing.md)
- Exact behavior and non-goals: [limitations](limitations.md)
- Compatibility and feature matrix: [compatibility](compatibility.md)
- Security and operations checklist: [security](security.md)
- Provider and backend recipes: [providers](providers.md)
- Compile-tested/runnable examples: [keldstone-docs-examples](../crates/keldstone-docs-examples/README.md)

## Capability lookup

| You need | Use |
| --- | --- |
| Accounts, login, email verification, password reset, magic links, remember-me | `keldstone-auth-session` + `keldstone-auth-sqlx` |
| Embedded account pages | `keldstone-auth-ui` |
| OAuth/OIDC, passkeys, JWT/JWKS, API keys | `keldstone-auth-oauth`, `keldstone-auth-passkey`, `keldstone-auth-jwt`, `keldstone-auth-api-key` |
| TOTP, recovery codes, lockout, step-up | `keldstone-auth-totp`, `keldstone-auth-session` |
| Enterprise SSO and JIT organization membership (OIDC domain discovery or SAML) | `keldstone-auth-sso` or `keldstone-auth-saml` + `keldstone-orgs` |
| SCIM 2.0 user/group provisioning | `keldstone-scim` |
| Organizations, memberships, roles, invitations, active organization, rename/delete/ownership transfer | `keldstone-orgs` |
| Security audit history | `keldstone-audit` |
| Audit query, keyset pagination, retention, and JSONL/CSV export | `keldstone-audit` service APIs |
| Durable jobs, cron, retries, transactional outbox | `keldstone-jobs` |
| Transactional email | `keldstone-mail` |
| Email/Slack/dev notifications | `keldstone-notify` |
| Reliable customer webhooks | `keldstone-webhooks` |
| Verify inbound signed webhooks | `keldstone-webhook` |
| SQLx pool, migrations, pagination, allowlisted sort/filter query helpers, tenant transactions, statement logging, query spans, pool readiness | `keldstone-sqlx` |
| SeaORM over the SQLx pool | `keldstone-seaorm` |
| Redis sessions, rate limits, login lockout, idempotency, response cache | `keldstone-redis` |
| SQL storage for sessions, rate limits, idempotency, migrations, tenant RLS | `keldstone-sqlx` + `keldstone-auth-sqlx` |
| Typed TTL cache with tags/stale/singleflight, optionally Redis-distributed | `keldstone-cache` |
| Fenced coordination leases with ownership checks | `keldstone-lease` |
| Object storage and direct uploads | `keldstone-storage` |
| Layered config with redacted secrets and reload | `keldstone-config` |
| Runtime feature flags and percentage rollouts | `keldstone-flags` |
| Tenant resolution and explicit RLS helpers | `keldstone-tenancy` + `keldstone-sqlx` |
| Outbound HTTP with retries, DNS-pinned SSRF policy, and circuit breaker | `keldstone-http-client` |
| Embed a Tower service or embed Keldstone in Tower | `keldstone-tower` |
| AWS API Gateway/Lambda events | `keldstone-lambda` |
| Typed pub/sub, presence, SSE/WebSocket bridges | `keldstone-pubsub` |
| Localization | `keldstone-i18n` |
| Logs, OTel, OTLP traces/metrics/logs | `keldstone-telemetry`, `keldstone-trace` |
| Typed context, service registry, lifecycle, ordered shutdown | `keldstone-stack` |
| Templates and Vite assets | `keldstone-templates` |
| Deterministic test time | `keldstone-clock` |
| Test directory, service overrides, mock upstream, redaction | `keldstone-testkit` |
| Route catalog, request tester, jobs/mail views | `keldstone-panel` |
| Rust-generated clients | `keldstone-client-gen` |
| Scaffolding, dev loop, contracts, checks | `keldstone-cli` |
| HTTP-01 ACME certificates | `keldstone-acme` |
| Large NDJSON/CSV streaming exports | core feature `streaming-response` |

## Core feature flags

Enable individual features, or `batteries` for the common web/transport set.
The default feature set remains empty.

### Transport and runtime

| Feature | What it adds |
| --- | --- |
| `tls` | Native TLS with SNI, optional client certificates, and certificate reload. |
| `http2` | HTTP/2 over TLS or h2c. |
| `http3` | HTTP/3 over QUIC; implies `tls` and `http2`. |
| `uds` | Unix-domain listeners with explicit permissions and cleanup. HTTP/3 is rejected on UDS. |
| `systemd` | Inherited systemd TCP/Unix stream listeners via `listenfd`; implies `uds`. |
| `in-process` | Production buffered app invocation (`InProcessClient`/`App::invoke`) without the testing gate. |
| `testing` | Test client/server helpers, case-insensitive header accessors, an opt-in bounded cookie jar, and SSE test streams; with `websocket`, a typed WebSocket test client. Implies `in-process`. |
| `request-limits` | Request deadlines and body/header limits. |

### Input, validation, and encoding

| Feature | What it adds |
| --- | --- |
| `validation` | Garde-backed field validation with structured Problem Details. |
| `form` | URL-encoded and multipart form bodies; implies `multipart`. |
| `multipart` | Bounded multipart parsing and top-level file fields. |
| `xml` | XML request/response bodies. |
| `yaml` | YAML request/response bodies. |
| `messagepack` | MessagePack bodies and the MessagePack WebSocket codec. |
| `negotiation` | `Accept`/`Content-Type` negotiation helpers. |
| `request-decompression` | gzip/deflate request decoding. |
| `compression-brotli` | Brotli response compression. |
| `compression-zstd` | Zstandard response compression. |

### Web, sessions, and security

| Feature | What it adds |
| --- | --- |
| `static-files` | Bounded static file serving with range/ETag support. |
| `cookies` | Signed cookies. |
| `private-cookies` | Encrypted private cookies; implies `cookies`. |
| `sessions` | Server-side sessions and session middleware; implies `cookies`. |
| `csrf` | Form CSRF tokens; implies `sessions`. |
| `flash` | Flash messages; implies `sessions`. |
| `auth` | Authentication extractors and current-user helpers. |
| `authorization` | Authorization helpers and role/permission hooks. |
| `security` | Security headers, trusted proxies, and forwarded header handling. |
| `rate-limit` | Fixed-window, sliding-window-counter, and token-bucket limiting with injectable clock. |
| `response-cache` | Buffered response caching. |
| `idempotency` | `Idempotency-Key` claim/replay middleware. |
| `dev-errors` | Development error pages; never enabled by default. |

### Contracts, streaming, and observability

| Feature | What it adds |
| --- | --- |
| `openapi` | OpenAPI 3.1 document and docs viewer/presets. |
| `metrics` | Prometheus route-template metrics. |
| `health` | Health/readiness endpoints with synchronous and async checks. |
| `otel` | W3C trace propagation and OpenTelemetry integration. |
| `sse` | Server-sent event responses. |
| `streaming-input` | Typed NDJSON request bodies. |
| `streaming-response` | Typed NDJSON and CSV response streaming for large exports; pairs with `.response_ndjson::<T>()`/`.response_bytes()` and pulls in the `csv` dependency. |
| `websocket` | Managed typed and raw WebSocket sessions. |
| `websocket-deflate` | Opt-in permessage-deflate for managed/typed routes and the raw API. |
| `websocket-http2` | HTTP/2 extended-CONNECT WebSocket transport. |
| `websocket-binary` | Codec routes with MessagePack/raw binary frames. |
| `batteries` | Meta-feature enabling the common web/transport/observability set. |

## Companion crates

### Async work and messaging

**`keldstone-jobs`** — durable typed jobs on memory, SQLite, PostgreSQL,
MySQL, or Redis. In addition to typed handlers and worker loops it owns
leases/heartbeats, retries/backoff, delayed/priority/unique jobs, timeouts,
per-queue concurrency and rate limits, admin get/list/retry/cancel/purge, the
`cron` scheduler, the `maintenance` task runner, the `outbox` event registry,
additive wakeup hints on memory/PostgreSQL (polling remains the fallback),
optional trace fields, and
injectable clocks. Queue limits are shared claim-time policy per backend state,
not durable queue configuration; every worker consuming a limited queue must
set the same limits. Use it for any work that must survive a request; do not
add an ad-hoc queue or retry loop.

**`keldstone-mail`** — validated messages and bounded attachments with
capture/SMTP/HTTP transports, templates, queued delivery over Jobs, optional
tracing, and `MailActivity` summaries. Use it instead of writing SMTP/queue
plumbing; it never requires production email in tests.

**`keldstone-notify`** — channel-neutral notification fan-out to email, signed
webhooks, and Slack, with optional queued delivery and the shared HTTP client
transport. Use it for internal/ops notifications; use `keldstone-webhooks` for
per-customer subscriptions, rotation, and delivery logs.

**`keldstone-webhooks`** — reliable outbound customer webhooks. Endpoint and
secret CRUD, rotation/revocation with dual signing, jobs-backed attempts,
delivery records, terminal-only retention/purge, dead-letter redelivery,
owner-scoped admin service helpers, optional AES-256-GCM secret encryption at
rest with key-ring rewrap, SSRF policy, dead-lettering, and
auto-disable. Use it for
customer integrations; do not hand-roll retries, signing, or rotation. The
`sqlite`/`postgres`/`mysql` features provide `SqlxWebhookStore`.

**`keldstone-webhook`** — inbound HMAC-SHA256 verification middleware with
timestamp tolerance and bounded replay protection. Use it for provider
callbacks; signatures accept `sha256=<hex>` or bare hex and timestamped
signatures cover `{timestamp}.{body}`.

### Identity, organizations, and audit

**`keldstone-auth-session`** — registration, password login, email verification,
password reset, magic links, remember-me, session indexing, logout-everywhere,
`AuthRouter`/`AuthLayer`, and optional audit. The `mail`, `audit`, and `i18n`
features add localized/composed behavior. Lockout uses a separate
`LoginLockoutStore`; step-up uses a route guard and session marker.

**`keldstone-auth-sqlx`** — fixed-schema SQLx stores for sessions, users, tokens,
API keys, and lockout (`sqlite`/`postgres`/`mysql`, `api-keys`, `lockout`).
Use its setup helpers instead of inventing parallel auth tables.

**`keldstone-auth-oauth`** — authorization-code + PKCE OAuth/OIDC flows,
callback routes, and external identity linking.

**`keldstone-auth-passkey`** — WebAuthn/passkey registration and authentication
ceremonies with credential storage over `webauthn-rs`.

**`keldstone-auth-jwt`** — JWT/JWKS verification with optional OIDC ID-token
validation (`oidc`) and auth middleware.

**`keldstone-auth-api-key`** — API keys/PATs with hashed storage, last-used
throttling, scope guards, middleware, current-user management routes, and
optional audit.

**`keldstone-auth-totp`** — RFC 6238 TOTP and single-use recovery codes. AES-256-GCM
encrypted secrets, caller-provided key, replay prevention, provisioning URI,
key ring with key IDs, activation/rotation/rewrap and retire-only grace
support, and memory/SQLx stores (`sqlx`, `sqlite`, `postgres`, `mysql`).
Callers must authorize/rate-limit enrollment and verification.

**`keldstone-auth-password`** — Argon2id hashing/verification helpers.

**`keldstone-auth-ui`** — embedded login/register/account pages for
`AuthRouter` applications, including OAuth links and passkey browser
ceremonies.

**`keldstone-orgs`** — organizations, memberships, owner/admin/member roles,
hashed single-use expiring invitations, active organization selection, role
guards, rename/delete/ownership-transfer lifecycle operations, deletion guards
for companion SSO/SCIM state, and optional audit. Memory and SQLx stores
(`sqlx`, `sqlite`, `postgres`, `mysql`); `tenancy` adds a tenant resolver.
Organization ids from clients are candidates only; membership is always
re-checked.

**`keldstone-auth-sso`** — per-organization OIDC SSO connections with domain
discovery, authorization-code + PKCE + state/nonce validation, JIT account
provisioning and organization membership, encrypted client secrets, and
memory/SQLx connection and pending-state stores (`sqlx`, `sqlite`, `postgres`,
`mysql`). SAML Web SSO is the separate `keldstone-auth-saml` companion.

**`keldstone-auth-saml`** — per-organization SP-initiated SAML 2.0 Web SSO on
`keldstone-auth-session` accounts and `keldstone-orgs` organizations, with
HTTP-Redirect `AuthnRequest`, HTTP-POST `SAMLResponse`, unsigned SP metadata,
one-time pending state, atomic assertion-id replay protection, signed
Response/Assertion validation, and optional `require-assertions-signed`
enforcement. It provides memory and SQLx stores (`sqlx`, `sqlite`, `postgres`,
`mysql`), optional `audit` events, admin and login routers, and an
organization-deletion guard. The pinned `samael` 0.1.0 dependency enables only
`sp` (no SHA-1 or RSA PKCS#1 v1.5); IdP metadata is trusted out of band and is
never fetched or signature-verified. No IdP-initiated SSO, SLO, artifact
binding, ECP, encrypted assertions, SP-signed AuthnRequests, group/role
mapping, or UI is included.

**`keldstone-scim`** — SCIM 2.0 User and Group provisioning over
`AuthService`/`OrgService`, with per-organization hashed bearer tokens,
memory/SQLx stores, configurable admin/member group mappings, and audit hooks.
SCIM never grants organization ownership.

**`keldstone-audit`** — append-only safe audit events with memory and optional
SQLx stores (`sqlx`, `sqlite`, `postgres`, `mysql`). Auth-session, API-key and
orgs hooks already emit actions; additive query/retention/export APIs support
filtered keyset pagination, explicit age/count retention, and bounded
JSONL/CSV exports. Applications own admin authorization routes; never put
secrets or raw tokens in audit metadata.

**`keldstone-authz-casbin`** — Apache Casbin policy adapter for applications
that already use Casbin authorization models.

### Data, configuration, and state

**`keldstone-sqlx`** — official SQLx pool wrapper with safe `DbError` mapping,
migration status/verify/rollback reporting, generated DB admin helpers,
offset and cursor pagination (`Page<T>`, `CursorParams`, `CursorPage`),
unconditional allowlisted sort/filter query helpers (`SortPolicy`/`FilterPolicy`
append safe `ORDER BY`/`WHERE` fragments with bound filter values),
`sessions`, optional SQLx statement/slow-statement logging (`telemetry`,
disabled by default), explicit query spans (`spans`, with safe default fields
and no automatic query interception), pool saturation/readiness helpers
(`readiness`, no automatic health check), and the `tenancy` transaction helper.
`Page::total` remains a native `u64` but exports the `uint53` schema. The
tenancy helper uses a parameterized, transaction-local `set_config`;
applications own the policy.

**`keldstone-seaorm`** — SeaORM adapter over the application-owned SQLx pool;
SQLx remains the canonical migration layer.

**`keldstone-redis`** — official Redis stores for sessions (`sessions`),
rate limiting (`rate-limit`), login lockout (`auth-lockout`), idempotency
(`idempotency`), and response cache (`response-cache`) over one connection
manager. Standalone Redis semantics; no Cluster/Sentinel discovery.

**`keldstone-cache`** — typed TTL cache with get/set/delete, tag/prefix
invalidation, stale-while-revalidate, per-key singleflight, bounded entries,
and bounded in-flight loaders. Memory by default; `redis` adds explicit
key/tag indexes plus the opt-in `RedisSingleflight` coordinator for fenced
cross-instance cache-fill singleflight (not a general lock, no invalidation
fencing). Bounded errors and configurable stale-on-error; no request-path key
scans.

**`keldstone-lease`** — fenced try-acquire/renew/release/expiry with monotonic
fencing tokens. Memory (`default`), PostgreSQL lease table (`postgres`), and
Redis `SET NX PX` + Lua (`redis`) backends, plus advisory `is_current` checks;
backend errors fail closed. It is a coordination primitive, not a workflow
engine or exactly-once guarantee.

**`keldstone-storage`** — object storage with local/memory/OpenDAL drivers,
streaming put/get, signed upload/download, direct upload, range downloads,
post-upload hooks, and S3/GCS/Azure cloud features.

**`keldstone-config`** — layered TOML/environment configuration, typed sections,
`SecretString` redaction, and optional `reload` integration with stack.

**`keldstone-flags`** — static `FlagSet` plus runtime `FlagStore`/`FlagHandle`
reload/replace with panic isolation and last-known-good behavior. Rules support
defaults, subject allow/deny lists, and stable percentage rollouts. In-process
only; no hosted control plane.

**`keldstone-tenancy`** — tenant resolution middleware with header, path,
subdomain, and principal-claim resolvers. It produces context; it does not
silently set database claims.

### Transport, adapters, and observability

**`keldstone-http-client`** — buffered outbound HTTP with bounded responses,
JSON/text/binary bodies, caller headers, bearer auth, opt-in idempotent
retries, Retry-After, safe errors, and tracing. `ssrf` adds `UrlPolicy`,
injectable DNS resolution with validated-address pinning, bounded manually
followed redirects with per-hop revalidation, downgrade rejection, and
cross-origin credential stripping; clients without a policy keep reqwest
behavior. `resilience` adds per-origin circuit breaking; `otel` propagates
trace context.

**`keldstone-tower`** — buffered forward bridge from Tower services to Keldstone raw
routes/middleware and reverse `KeldstoneService` adapter. Request/response limits
and safe error mapping; streaming, WebSockets, gRPC, and trailers are not
bridged.

**`keldstone-lambda`** — buffered API Gateway HTTP API v2/REST proxy v1 adapter
over production in-process invocation, with base64 bodies, multi-value
headers/query, limits, and safe errors. No Lambda runtime loop or AWS SDK.

**`keldstone-pubsub`** — typed pub/sub and presence with local/Redis/Postgres
backends, reconnect/degraded status, and optional SSE/WebSocket bridges with
authorizer callbacks.

**`keldstone-i18n`** — bounded `Accept-Language` negotiation, JSON/TOML or
in-memory catalogs, named interpolation, locale middleware/extensions, and
hooks for Problem Details, auth email, and templates. No ICU plural engine.

**`keldstone-templates`** — Askama and MiniJinja response helpers, Vite
manifest/dev-tag assets, and localized `TemplateMessages` (`i18n`).

**`keldstone-telemetry`** — structured logging (`fmt`), OpenTelemetry (`otel`),
and OTLP trace/metric/log exporters (`otlp`, `otlp-metrics`, `otlp-logs`) with
an explicit shutdown guard.

**`keldstone-trace`** — small W3C Trace Context validation/formatting helpers
used by core, HTTP client, jobs, notify, and telemetry; optional `otel`
bridge.

**`keldstone-stack`** — typed `AppContext`/service registry, lifecycle hooks,
request scopes, readiness, and `AppRuntime::serve_until` ordered shutdown
(HTTP, workers, lifecycle, telemetry). Feature flags wire config/jobs/mail/
storage/panel/sqlx/lifecycle/runtime/seaorm/http-client; the optional
`housekeeping` bundle registers common cleanup handles on a
`keldstone-jobs` maintenance runner with explicit retention choices.

## Tooling and testing

**`keldstone-cli`** — `new`, `dev`, `routes`, `openapi`, `client`, `asyncapi`,
`generate`, `doctor`, `check`, `contract diff`, `explain`, `db`, `jobs`, and
`upgrade`. Starter exporters support manifest v2–v6, catalog, and OpenAPI.

**`keldstone-client-gen`** — library/CLI generating typed buffered JSON clients
from manifest v6 or OpenAPI 3.1: Rust targeting `keldstone-http-client` (default)
or standalone stdlib-only Python; supports `--language`, `--output-path`,
`--check`, and `--skip-unsupported` (skip unsupported operations in mixed
documents). Nullable query/header parameters become optional fields.
TypeScript generation and streaming/WebSocket clients remain separate.

**`keldstone-panel`** — loopback embedded developer panel with route catalog,
schemas, same-origin HTTP/WebSocket request testing, request-log aggregates,
saved requests/environments, manifest/OpenAPI downloads, and optional read-only
jobs/mail views. It is not a request proxy and does not store bodies.

**`keldstone-clock`** — `Clock`, `SystemClock`, and `ManualClock` used across
auth, webhooks, rate limits, sessions, idempotency, response caching, cache,
the in-memory lease backend, jobs, and signed storage URLs. Internal
monotonic/protocol timers, entropy, file-system timestamps, Postgres/Redis lease
timing, and the Redis cache store remain system-clock exceptions.

**`keldstone-testkit`** — temporary directories, service overrides, snapshot
redaction, mock HTTP upstreams, and storage/mail/job test helpers.

**`keldstone-docs-examples`** — nonpublished compile-tested examples and the
contract-safety sweep: it discovers public `*Router` types and checks route
catalogs, manifest v2-v6, OpenAPI, AsyncAPI, Rust/Python client generation,
and a combined app mounting every exportable representative router against a
checked-in route inventory. TypeScript generation consumes checked-in manifest
snapshots in the `keldstone-client` package test suite. Passkey's typed
responses now export manifest operations. Remaining allowlisted gaps are
untyped OAuth/SSO start/callback and SAML start/ACS/metadata responses, and raw
SCIM handlers.

**`keldstone-acme`** — optional HTTP-01 ACME provisioning for the native TLS
certificate reloader.

## Composition rules

- Start with `keldstone`; enable individual features or `batteries`. Never add a
  companion's dependency to the core default graph.
- Each companion owns its persistence trait and optional SQLx/Redis backend. If
  you need a different backend, implement the existing trait instead of
  duplicating the service logic.
- Domain policy (organizations, permissions, tenant RLS) belongs in your app or
  domain companion, not in core or `auth-session`.
- At-least-once is the contract for jobs and webhooks: handlers/deliveries must
  be idempotent. Leases and caches are not exactly-once guarantees.
- Secrets, tokens, bodies, and raw errors belong neither in logs nor audit
  metadata; use the redacted `Debug` types and bounded error surfaces.
