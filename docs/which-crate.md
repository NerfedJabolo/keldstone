# Which crate do I use?

Keldstone has one public HTTP facade, a set of opt-in core features, and a
family of official companion crates. Pick the smallest surface that owns the
capability. This page is the decision guide; the exhaustive crate and feature
list is the [batteries and feature reference](batteries.md).

- Wiring details and code: [official integrations](integrations.md)
- End-to-end product shapes: [recipes and playbooks](recipes.md)
- Compile-tested/runnable examples:
  [keldstone-docs-examples](../crates/keldstone-docs-examples/README.md)
- Actual feature names and backends:
  [compatibility and feature matrix](compatibility.md)
- Secure placement of the resulting middleware:
  [middleware ordering and placement](middleware-ordering.md)

Most applications depend only on `keldstone`. The `keldstone-core`,
`keldstone-http`, and `keldstone-derive` crates are the facade's building blocks;
application code normally uses the `keldstone` re-exports.

## Decide in three questions

1. **Does the behavior belong to every HTTP request?** Routing, validation,
   responses, guards, sessions, CSRF, compression, limits, metrics, and similar
   request-pipeline behavior are core `keldstone` features.
2. **Does the capability own persistent state, a domain model, a protocol, or
   a heavy dependency?** Use the companion crate that owns it rather than
   growing the core or hand-writing the same plumbing.
3. **Is it for development only?** Use `keldstone-panel`, the CLI, the testing
   feature, `keldstone-testkit`, or `keldstone-docs-examples`; do not compile or
   mount them into production paths just because they are convenient.

Nothing is installed by compilation alone. A feature still needs its layer,
router, guard, or handler mounted, and a companion crate still needs its store
and routes wired. Check the [security checklist](security.md) before exposing a
service.

## Core features first

These are feature-gated modules inside the `keldstone` crate. Use them before
writing equivalent middleware.

| Requirement | Surface |
| --- | --- |
| Typed routes, route groups, typed inputs, guards, typed layers, route-agnostic middleware, Problem Details | `keldstone` defaults |
| `pattern`, `format`, and nested `garde` body validation | `validation` |
| TLS, HTTP/2, HTTP/3, Unix-domain sockets, systemd listeners, buffered in-process invocation | `tls`, `http2`, `http3`, `uds`, `systemd`, `in-process` |
| Signed/private cookies, server-side sessions, CSRF, flash messages | `cookies`, `private-cookies`, `sessions`, `csrf`, `flash` |
| Static files with range/ETag handling | `static-files` |
| URL-encoded/multipart forms and XML, YAML, or MessagePack bodies | `form`, `multipart`, `xml`, `yaml`, `messagepack` |
| Content negotiation, response compression, request decompression | `negotiation`, built-in gzip, `compression-brotli`, `compression-zstd`, `request-decompression` |
| Security headers and trusted-proxy handling | `security` |
| Rate limits, idempotency keys, response caching | `rate-limit`, `idempotency`, `response-cache` |
| Bearer/Basic/API-key parsing and authorization helpers | `auth`, `authorization` |
| OpenAPI, metrics, health/readiness, trace propagation/OpenTelemetry hooks | `openapi`, `metrics`, `health`, `otel` |
| SSE, typed/raw WebSockets, binary WebSocket routes, NDJSON request streams | `sse`, `websocket`, `websocket-deflate`, `websocket-http2`, `websocket-binary`, `streaming-input` |
| Body, concurrency, and timeout limits | `request-limits` |
| Test client/server helpers | `testing` |

`auth` parses credentials into typed fields. It does not verify a token, look up
a session, or authenticate an API key. Verification belongs to
`keldstone-auth-session`, `keldstone-auth-jwt`, `keldstone-auth-api-key`, or
your application's guard.

## Companion crate families

### Identity, organizations, and access

| Requirement | Use |
| --- | --- |
| Browser accounts: registration, login, verification, reset, magic links, remember-me, lockout, step-up | `keldstone-auth-session` + a store such as `keldstone-auth-sqlx`; `keldstone-auth-ui` for embedded pages |
| Password hashing/verification on its own | `keldstone-auth-password` |
| OAuth/OIDC authorization-code login | `keldstone-auth-oauth` |
| Passkey/WebAuthn registration and login | `keldstone-auth-passkey` |
| JWT/JWKS verification (optional OIDC ID-token validation) | `keldstone-auth-jwt` |
| API keys/PATs with scopes and management routes | `keldstone-auth-api-key`; SQLx storage through `keldstone-auth-sqlx` |
| TOTP enrollment, recovery codes, and replay prevention | `keldstone-auth-totp` |
| Enterprise per-organization OIDC or SAML SSO | `keldstone-auth-sso` (OIDC) or `keldstone-auth-saml` (SAML), with `keldstone-orgs` |
| SCIM user/group provisioning | `keldstone-scim` |
| Organizations, memberships, roles, invitations, active organization | `keldstone-orgs` |
| Tenant resolution from headers, paths, subdomains, or claims | `keldstone-tenancy` |
| Casbin policy evaluation | `keldstone-authz-casbin`; simple role/scope guards come from `keldstone` and `keldstone-orgs` |
| Append-only audit events, querying, retention, and export | `keldstone-audit`; auth, API-key, and org crates can emit events |

### Durable work, messaging, and delivery

| Requirement | Use |
| --- | --- |
| Durable typed jobs, cron, retries, transactional outbox, queue limits | `keldstone-jobs` |
| Transactional email over capture/SMTP/HTTP with queued delivery | `keldstone-mail` |
| Internal email, signed webhook, and Slack fan-out | `keldstone-notify` |
| Reliable per-customer outbound webhooks with signing and rotation | `keldstone-webhooks` |
| Inbound provider webhook signature verification | `keldstone-webhook` |
| Ephemeral pub/sub, presence, and SSE/WebSocket bridges | `keldstone-pubsub` |

Jobs and webhook deliveries are at-least-once. Make handlers and receivers
idempotent; use `keldstone-jobs` when work must survive a process, and
`keldstone-pubsub` only for ephemeral fan-out.

### Data, configuration, and state

| Requirement | Use |
| --- | --- |
| SQLx pool wrapper, migrations reporting/rollback, pagination, tenant transaction helper, pool readiness | `keldstone-sqlx` |
| SeaORM queries over the application-owned SQLx pool | `keldstone-seaorm` |
| Redis sessions, rate-limit/login-lockout/idempotency/response-cache stores | `keldstone-redis` |
| Typed TTL cache with tags, stale-while-revalidate, and singleflight | `keldstone-cache`; its `redis` feature adds shared storage and distributed singleflight |
| Fenced ownership leases across workers | `keldstone-lease` |
| Object storage, signed uploads/downloads, and streaming | `keldstone-storage` |
| Layered TOML/environment configuration with redacted secrets and reload | `keldstone-config` |
| Runtime feature flags with allow/deny and percentage rollouts | `keldstone-flags` |

Store features belong on the crate that owns the data: `keldstone-auth-sqlx`
for auth tables, `keldstone-auth-api-key` plus `keldstone-auth-sqlx`'s
`api-keys` feature for API keys, `keldstone-sqlx` and its owning companion for
tenant/session/idempotency stores, and so on. See the
[compatibility matrix](compatibility.md#companion-crate-feature-matrix) for the
complete feature table.

### Operations, adapters, and tooling

| Requirement | Use |
| --- | --- |
| Structured logs, OpenTelemetry, OTLP traces/metrics/logs, shutdown guard | `keldstone-telemetry` |
| Small W3C Trace Context helpers shared by crates | `keldstone-trace` |
| Bounded outbound HTTP with opt-in retries, SSRF policy, and circuit breaker | `keldstone-http-client` |
| Typed service registry, lifecycle hooks, request scopes, ordered shutdown | `keldstone-stack` |
| Askama/MiniJinja response helpers and Vite assets | `keldstone-templates` |
| Locale negotiation and message catalogs | `keldstone-i18n` |
| Embed a Tower service in Keldstone or expose Keldstone to Tower | `keldstone-tower` |
| AWS API Gateway/Lambda event adapter | `keldstone-lambda` |
| HTTP-01 ACME provisioning for the native TLS reloader | `keldstone-acme` |
| Temporary directories, service overrides, mock upstreams, redaction | `keldstone-testkit` |
| Injectable time for deterministic tests | `keldstone-clock` |
| Route catalog, request tester, and manifest/OpenAPI downloads | `keldstone-panel` (development tool; loopback-only by default) |
| Project scaffolding, dev loop, exports, generators, and checks | `keldstone-cli` (command `keldstone`) |
| Typed Rust or Python clients from manifest v6/OpenAPI 3.1 | `keldstone-client-gen` |
| Generated TypeScript fetch client and runtime | `keldstone-client` package plus the CLI/client generator |
| Node-native server adapter | `keldstone-node` package (separate parity track) |
| Experimental Node native transport | `crates/keldstone-node` and `crates/keldstone-node-native`; previews only, not the supported application path |
| Compile-tested examples backing the guides | `keldstone-docs-examples` (example crate, not an application dependency) |

## Look-alike crates: choose deliberately

| You might reach for | Use when | Do not confuse it with |
| --- | --- | --- |
| `keldstone-auth-session` | You have human browser users and server-side sessions | `keldstone-auth-jwt`, which verifies tokens but does not create accounts or sessions |
| `keldstone-auth-api-key` | Machine clients authenticate with per-tenant keys/PATs | `keldstone-auth-jwt`, which validates JWTs from an external issuer |
| `keldstone-auth-jwt` | You accept compact JWTs issued elsewhere | `keldstone-auth-oauth`, which runs the interactive browser login flow |
| `keldstone-auth-oauth` | A provider redirects users back to your app for identity linking/login | `keldstone-auth-sso`, which is per-organization enterprise OIDC with JIT membership |
| `keldstone-auth-sso` / `keldstone-auth-saml` | Enterprise customers configure per-organization SSO | `keldstone-auth-oauth`, the application-wide OAuth login client |
| `keldstone-orgs` | You model teams, memberships, roles, and invitations | `keldstone-tenancy`, which only resolves the current tenant |
| `keldstone-tenancy` | You need a verified tenant id for a request | `keldstone-orgs`, which owns membership and role policy; combine them when the tenant is an organization |
| `keldstone-jobs` | Work must survive a crash and be retried | `keldstone-pubsub`, which is ephemeral messaging, not durable delivery |
| `keldstone-pubsub` | Live fan-out, presence, or SSE/WebSocket push is enough | `keldstone-jobs` for anything requiring retry or persistence |
| `keldstone-mail` | Your application sends transactional or queued email | `keldstone-notify`, which fans out channels; `keldstone-webhooks`, which delivers customer webhooks |
| `keldstone-notify` | Internal/ops notifications over email, Slack, or signed webhooks | `keldstone-webhooks`, which owns per-customer endpoints, rotation, retries, and delivery records |
| `keldstone-webhooks` | Customers subscribe to events from your service | `keldstone-webhook`, the inbound HMAC verifier for callbacks you receive |
| `keldstone-cache` | You need an in-process typed TTL cache with tags and singleflight | `keldstone-redis`, which provides stores for sessions, rate limits, idempotency, response caching, and login lockout |
| `keldstone-redis` | Sessions, rate-limit state, idempotency records, or response cache must be shared across replicas | `keldstone-cache`, whose Redis feature is the cache backend, not the other stores |
| `keldstone-lease` | Multiple workers need fenced single-writer coordination | `keldstone-cache`, which can coalesce loads but is not a general lock |
| `keldstone-sqlx` | You want the official SQLx wrapper, migration reporting, pagination, and explicit transaction helpers | `keldstone-seaorm`, which queries the same SQLx pool but does not replace migrations |
| `keldstone-auth-sqlx` | You need the fixed-schema auth/API-key/lockout tables | `keldstone-sqlx`, which is generic database plumbing and does not own auth tables |
| `keldstone-flags` | You need runtime, per-subject or percentage rollout decisions | Cargo features, which are compile-time capability switches |
| `keldstone-config` | You need layered configuration, redacted secrets, and optional reload | `keldstone-flags` for feature decisions at runtime |
| `keldstone-telemetry` | You need provider setup, exporters, and a shutdown guard | `keldstone-trace`, which is only trace-context parsing/formatting and propagation |
| `keldstone-templates` | You need server-rendered templates and Vite asset tags | `keldstone` `static-files`, which serves already-built files |
| `keldstone-storage` | You need object storage, signed URLs, or direct uploads | `keldstone` `static-files`, which serves checked-in or local static assets |
| `keldstone-testkit` | You need temp dirs, mock upstreams, service overrides, or fixture helpers | The core `testing` feature, which provides `TestClient`/`TestServer`; use both when needed |
| `keldstone-http-client` | You want bounded responses, safe errors, opt-in retries, and optional SSRF/resilience policy | Direct `reqwest` when you truly need raw transport control and accept owning those policies |
| `keldstone-stack` | You want typed services, lifecycle hooks, and ordered worker/telemetry shutdown | Plain `App` wiring when a single binary with no service registry is simpler |
| `keldstone-panel` | You are developing locally and want a route/request inspector | The OpenAPI docs viewer, which is for consumers; mount the panel only where appropriate |
| `keldstone-client-gen` | You want a typed Rust or Python client from the contract | The TypeScript client pipeline (`keldstone-client` package and CLI) |
| `keldstone-lambda` | You deploy buffered API Gateway/Lambda events | The core `in-process` feature, which is the invocation primitive the adapter builds on |
| `keldstone-tower` | You must bridge a buffered Tower service or expose Keldstone as one | A route handler for ordinary Keldstone routing |

## Choose the smallest feature set

- Start with the features the application actually uses; `batteries` is a
  convenience meta-feature, not a requirement. The default feature set is empty.
- Add companion crates explicitly. They are not part of `batteries`.
- Keep `testing`, `dev-errors`, `http3`, and optional codecs out of a production
  build when they are not used.
- Cargo features unify across a workspace. Inspect the selected graph with
  `cargo tree -e features -i keldstone` (and for a companion) before release.
- Do not duplicate a companion's store, middleware, or retry logic in an
  application when the companion already owns it; implement its existing trait
  when you need a different backend.

For concrete feature combinations by application shape, see
[choose the smallest feature set](compatibility.md#choose-the-smallest-feature-set).
For the exact wiring order of auth, sessions, API keys, organization context,
and rate limits, read
[middleware ordering and placement](middleware-ordering.md).

## Still not sure?

- Look up the capability in the [batteries guide](batteries.md#capability-lookup)
  or the [recipes and playbooks](recipes.md).
- Follow the executable version in the
  [documentation examples](../crates/keldstone-docs-examples/README.md); each
  gallery command maps back to a guide.
- Check [limitations](limitations.md) before designing around an edge, and the
  [security checklist](security.md) before exposing the result.
