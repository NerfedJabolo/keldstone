# Keldstone

Keldstone is a Rust-first backend HTTP framework. It is being built around a
custom HTTP/1.1 engine on Tokio, typed route contracts for Rust handlers, and
an optional TypeScript path: generated typed clients, followed by a Node.js
adapter for TypeScript-only servers.

The M0 foundations, the M1 HTTP/1.1 engine, the M2 typed Rust framework core,
the M3 generated TypeScript client, the M4 Rust v1 hardening, and the M5 Node
adapter are implemented, followed by the M6 native TLS/HTTP2 work and the
Node adapter TLS/HTTP2 follow-up. The Rust crates are at **1.5.2**, the
`keldstone-client` package is at **1.1.0**, and `keldstone-node` is
**0.3.0-experimental.0** on the experimental npm channel.

The public core package and library crate are both **`keldstone`**, so
imports are `use keldstone::...`:

```toml
keldstone = { version = "1.5.2", features = ["batteries"] }
```

The proc-macro package is `keldstone-derive` and the CLI package is
`keldstone-cli`; the installed command is `keldstone`.
New to the crate set? Start with [Which crate do I use?](docs/which-crate.md)
to choose between core features and companion crates, and check
[Middleware ordering and placement](docs/middleware-ordering.md) before mounting
auth, API-key, or organization-context layers.

New to Keldstone entirely? Start with the [learning path](docs/tutorials/README.md)
and build the [Bookmarks write-along](docs/tutorials/README.md#bookmarks-write-along).
The checked-in [reference implementation](tutorials/bookmarks/README.md) is a
small authenticated API with SQLite persistence, a background digest job, and
tests.
The in-house engine was retained after the bounded optimization pass: pinned
CPU-cost probes did not establish a reliable performance miss, but the
dedicated-host throughput/p99 parity gate could not be certified on this shared
development host. No performance-parity claim is published; see the
[M4 gate report](benchmarks/results/2026-12-25-m4-rust-v1-gate.md).

The Node adapter originally targeted an N-API bridge. The bridge missed the
Fastify parity gate after the bridge spike and the one bounded redesign, so
the approved fallback was invoked and the shipped adapter is pure TypeScript
on Node's built-in HTTP, HTTPS, and HTTP/2 servers. The final five-trial pinned
reference JSON run
recorded 82,607 req/s and 1.509 ms p99 for the adapter versus 69,950 req/s and
1.749 ms p99 for Fastify, but a follow-up seven-trial run with explicit
CPU/memory ceilings found parity: 71,832 vs 70,149 req/s and a paired median
ratio of 100.3% (range 84.6%-112.0%). The 18% margin in the five-trial run is
host variance. The development host was shared and run-to-run variance was
large; the [M5 gate report](benchmarks/results/2026-12-25-m5-node-adapter-gate.md)
and [resource-capped recheck](benchmarks/results/2026-12-26-m5-node-adapter-resource-capped.md)
record the bridge attempts, fallback iterations, ceilings, and host caveat.
No dedicated-host performance claim is published.

A dedicated-host protocol for the next Rust engine and Node adapter
performance gate is pre-registered in
[benchmarks/performance-protocol.md](benchmarks/performance-protocol.md).
Phase 0 tooling is in place and smoke-tested, but the gate has not been run on
a dedicated host; no engine optimization or fallback decision has been made.
See the [Phase 0 readiness record](benchmarks/results/2026-12-26-performance-phase0-readiness.md).
The separate TLS/HTTP2 protocol and Rust/Node baselines are in place in
[benchmarks/tls-http2-performance-protocol.md](benchmarks/tls-http2-performance-protocol.md);
those dedicated-host runs are also pending.

M6.0 (native TLS/HTTP2 foundation decisions, HTTP/2 requirements, and a
rustls+h2 protocol spike), M6.1 (feature-gated HTTP/1.1 over TLS), M6.2
(feature-gated HTTP/2 over TLS and prior-knowledge h2c), and M6.3 (hardening,
documentation, fuzz coverage, and release checks) are complete. M6.4 adds the
separate TLS/HTTP2 baselines and pre-registered protocol; its dedicated-host
measurement is pending. The Node adapter TLS/HTTP2 follow-up is complete. See
the
[M6 plan](docs/m6-tls-http2-plan.md) and the
[Rust framework guide](docs/framework.md).

Post-M6 Wave 1 is also implemented: route groups and route-agnostic
application/group middleware, typed header and cookie inputs with wire-name
overrides, allow-list/pattern/format validation and optional nested `garde`
body validation (`validation`), response helpers, error reporting hooks, and
optional `TestClient`/`TestServer` helpers (`testing`). The flat and grouped typed static-GET
allocation gates remain at one erased endpoint future per request. See
[ADR 0014](docs/adr/0014-wave1-routing-middleware-and-inputs.md) and the
[Rust framework guide](docs/framework.md).

Post-M6 Wave 2 is also implemented behind optional features: streaming static
files, cookies and signed cookies, server-side sessions, session-backed CSRF,
Bearer/Basic/API-key auth extractors, security headers and trusted-proxy
handling, bounded rate limiting, SSE, and known-length streaming responses.
All Wave 2 features are opt-in and absent from the default request path; see
[ADR 0015](docs/adr/0015-wave2-production-web-essentials.md).

Post-M6 Wave 3 is implemented as well: OpenAPI 3.1 export with a self-contained
docs viewer, additive contract-manifest v2 with constraints/header/cookie
metadata, route-template Prometheus metrics, liveness/readiness helpers, and an
optional OpenTelemetry metrics bridge. Manifest v1 and generated
Node/TypeScript clients remain stable; see
[ADR 0016](docs/adr/0016-wave3-openapi-metrics-and-docs.md).

Post-M6 Wave 4 adds opt-in streaming request bodies, bounded multipart uploads
with disk spooling, streaming gzip compression, HTTP/1.1 and TLS WebSocket
upgrades, and cooperative cancellation tokens. Streaming request bodies require
the server-mode opt-in and an explicit streaming raw route; the default request
path remains buffered. See
[ADR 0017](docs/adr/0017-wave4-streaming-uploads-and-websockets.md).

Post-M6 Wave 5 completes the roadmap with the opt-in `batteries` meta-feature,
the `keldstone` CLI (project scaffolding, dev runner, routes, OpenAPI, and client
generation), official `keldstone-sqlx` and `keldstone-templates` crates, and a
cookbook/deployment guide. See
[ADR 0018](docs/adr/0018-wave5-batteries-cli-and-integrations.md).

The Wave 5 follow-up closes the remaining integration gaps: CI compiles the
starter templates and exercises the CLI, the TypeScript generator and CLI
consume manifest v2, OpenAPI infers security schemes from canonical auth
extractors and inherits group tags, a full-stack SQLx/Askama starter ships, and
the opt-in `keldstone-redis` crate adds shared session/rate-limit stores.
Tracing now emits request spans with request-id correlation, and managed
WebSocket/multipart helpers cover subprotocols, idle heartbeats, and async
upload reads. See
[ADR 0019](docs/adr/0019-wave5-follow-up-hardening.md).

Server-side HTTP/3 over QUIC is now available behind the opt-in `http3`
feature. `TransportConfig::http3` serves QUIC on UDP on the same port as the
TCP listener, requires TLS 1.3, and reuses the typed/raw route and
streaming-body surfaces. The first surface excludes WebTransport, extended
CONNECT, 0-RTT, server push, and trailer visibility; no HTTP/3 conformance or
performance claim is published. See
[ADR 0020](docs/adr/0020-http3-over-quic.md).

The follow-up batteries pass adds negotiated responses with gzip/deflate/
Brotli/zstd (`compression-brotli`, `compression-zstd`), bounded request
decompression, typed URL-encoded/multipart form bodies, weak-ETag conditional
responses and a bounded response cache, idempotency keys, sliding sessions
with signing-key rotation, proxy CIDR/RFC 7239 trust, SSE replay, and
sliding-window/token-bucket rate limits. Auth is provided through the core
`authorization` feature plus the opt-in `keldstone-auth-jwt`,
`keldstone-auth-password`, and `keldstone-authz-casbin` crates, and OpenAPI now
accepts explicit security-scheme metadata. The JWT crate also has an optional
`oidc` feature for discovery and ID-token validation. The Redis companion also provides
idempotency and response-cache stores. WebSocket permessage-deflate is
available through `websocket-deflate`; safe-method HTTP/3 0-RTT and an
`AltSvc` middleware are also available, as are buffered request and response
HTTP trailers across HTTP/1.1, HTTP/2, and HTTP/3. See
[ADR 0021](docs/adr/0021-batteries-completion-and-auth-hardening.md).

The post-1.0 release follow-up adds MIT/Apache licensing and package metadata,
manifest v3 starter/CLI export, streaming `BodyLimit` budgets, route-level
`produces`/`consumes` constraints, mTLS convenience constructors, OpenAPI SRI
and nonce helpers, SQLx expired-session cleanup with PostgreSQL/MySQL test
features, and an ACME custom-root/Pebble harness. See
[ADR 0034](docs/adr/0034-release-followup-hardening.md).

The application capability expansion adds opt-in companion crates without
adding dependencies to the default `keldstone` build: `keldstone-jobs`/
`keldstone-mail`/`keldstone-notify` (jobs, mail, notifications), interactive auth
and OAuth/passkeys (`keldstone-auth-*`), `keldstone-pubsub` (pub/sub, presence,
SSE/WebSocket bridges), `keldstone-storage` (local/memory/OpenDAL providers,
signed direct upload/download, streaming, presign), and `keldstone-config`
plus an extended CLI `doctor` command and manifest v4/v5 streaming clients.
Core additions include a safe route catalog, named-route URL generation,
metrics/tracing conveniences, typed WebSocket routes, typed NDJSON streaming
request bodies, and CSRF form tokens (ADRs 0043–0046).
The optional `keldstone-panel` companion crate adds an embedded route catalog,
same-origin HTTP request tester, streaming response viewer, and manifest
v5/OpenAPI downloads (ADR 0047).
Developer workflow updates add catalog-aware CLI/exporters, opt-in starter
panel generation, automatic `keldstone dev` rebuilding, and generated-client
drift checks (ADR 0048).
The next developer workflow expansion adds typed error contracts/manifest v6,
dev diagnostics and `keldstone explain`, contract diff/check commands, app-owned
route/job/mailer/resource/deployment generators, optional `keldstone-stack` and
`keldstone-testkit`, an embedded auth account UI, Vite asset helpers, webhook
verification, tenancy/flags/telemetry companions, a bounded panel request
history, and `keldstone upgrade` diagnostics (ADR 0049). Some follow-ups remain
explicitly deferred; see the [limitations](docs/limitations.md).
Follow-through adds route source/deprecation metadata, `stack` and `fullstack`
starters, SQLx/testkit fixtures, panel WebSocket testing and browser-saved
requests, client watch and error-status aliases, config secret sources, auth
email HTML, SQLx pagination, OTLP trace export, and upgrade backups (ADR 0050).
Battery/full-stack routing adds `--with <battery>` composition, Vite dev
sidecar, panel request logging/saved environments/read-only jobs view,
OAuth/passkey auth flows, OTLP metrics/logs, job/mail spans, reloadable config,
request-scoped stack services, and CRUD/admin scaffolding (ADR 0051).
Platform-layer foundations add SQLx migration status/verify/rollback and DB
admin binaries, `keldstone-seaorm`, ordered stack lifecycle hooks, API keys/PATs,
append-only audit events, an optional outbound HTTP client, and typed
transactional outbox events over jobs (ADR 0052).
Keldstone 1.5.2 is the current patch release, with 1.5.1 as its published
SemVer baseline. It fixes developer-panel and `DevErrorPage` host gating to use
the effective request authority, and exposes that authority to raw handlers as
the `RequestAuthority` extension. It adds no crate names.

Keldstone 1.5.1 was the previous patch release, with 1.5.0 as its published
SemVer baseline. It adds full route-pattern validation to
`keldstone generate route --path` and reserves transport-managed `Date`,
`Message-ID`, and `Received` mail headers against custom overrides.

Keldstone 1.5.0 was the previous minor release, with 1.4.0 as its published
SemVer baseline. It closed the 1.4.0 audit and broad sweep findings across
idempotency isolation, HTTP/SSRF policy, mail and webhook delivery, jobs
cancellation and dedupe hardening, response-cache identity, CORS, OIDC/SSO
egress, CLI/client-gen source injection, auth UI and security headers, and
Node adapter parity. It adds no crate names.

Keldstone 1.4.0 was the previous minor release, with 1.3.0 as its published
SemVer baseline. It closed the 1.3.0 audit findings across trusted-proxy
scheme selection, response-cache directives, passkey enumeration and typed
contracts, SCIM case-insensitivity, trace header emission, CSRF/Accept
handling, CLI/scaffolding validation, and auth UI error reporting, and adds
clock injection for OAuth/passkey services and a SemVer-safe
`TraceContext::headers()` helper. It adds no crate names.

Keldstone 1.3.0 was the previous minor release, with 1.2.0 as its published
SemVer baseline. It closed the 1.2.0 consumer-feedback items: nullable
query/header parameters and mixed-app `--skip-unsupported` generation in
`keldstone-client-gen`, dependency placement inside `keldstone add` markers,
`Deserialize` for `keldstone_sqlx::Page<T>`, and clock-aware transactional job
enqueue helpers. It also adds the verification baseline for the next release:
past/future `ManualClock` gates, a packaged-consumer acceptance suite, manifest
v2–v6 and TypeScript contract sweeps, expanded middleware placement matrices,
additional fuzz targets, release-mode starter checks, and graceful-shutdown and
write-timeout abuse coverage. The 1.2 line added the ergonomics, CLI onboarding,
panel workbench, housekeeping, and project-hygiene baseline. See the
[1.5.0 release roadmap](docs/roadmap-1.5.md), the
[1.4.0 release roadmap](docs/roadmap-1.4.md), the
[1.3.0 release roadmap](docs/roadmap-1.3.md), the
[1.2.0 release roadmap](docs/roadmap-1.2.md), the
[1.1.0 release roadmap](docs/roadmap-1.1.md), and
[ADR 0062](docs/adr/0062-housekeeping-and-maintenance-tasks.md). The benchmark
harness and reporting procedure are included; certified dedicated-host
performance results remain pending and no new performance claim is made.
See the [application capability roadmap](docs/application-capabilities-roadmap.md),
the [batteries and feature reference](docs/batteries.md), the
[recipes and playbooks](docs/recipes.md), the
[1.0.0 release roadmap](docs/roadmap-1.0.md),
the [1.5.0 release roadmap](docs/roadmap-1.5.md),
the [1.4.0 release roadmap](docs/roadmap-1.4.md),
the [1.3.0 release roadmap](docs/roadmap-1.3.md),
the [1.2.0 release roadmap](docs/roadmap-1.2.md),
the [1.1.0 release roadmap](docs/roadmap-1.1.md),
[compatibility matrix](docs/compatibility.md), the
[security checklist](docs/security.md), the
[provider setup guide](docs/providers.md), and ADRs 0037–0062.
Node adapter manifest v4/v5 export remains on a separate track; nested
multipart file fields are deferred.

Node adapter full parity is now a committed program targeting `keldstone-node`
1.0, with the current `0.3.0-experimental.0` package versioned for the
explicit experimental npm channel. The architecture was approved in
[ADR 0035](docs/adr/0035-node-adapter-full-parity-architecture.md). The 0.5
native-engine spike missed its performance gate; [ADR 0036](docs/adr/0036-node-adapter-native-transport-exception.md)
keeps the native transport as an optional preview and scopes 1.0 certification
to Node-native application/contract parity. Release gates and the parity matrix
are in the [Node adapter parity roadmap](docs/node-parity-roadmap.md).

## Direction

- **Rust first.** For Rust applications, the server, router, contracts,
  validation, and protocol engine live in Rust. The optional Node adapter is
  a separate Node-native TypeScript surface outside the core's dependency
  graph.
- **Performance is a requirement, not a slogan.** Framework overhead is
  measured against recorded baselines. Allocation budgets and load benchmarks
  are part of the delivery gates.
- **Implementations are replaceable.** The in-house engine, zero-copy paths,
  and the original N-API Node bridge were bets. The bridge missed its parity
  gate and was replaced by a Node-native fallback; the in-house engine was
  retained after its bounded optimization pass. The fallback policy replaces a
  bottleneck with a proven foundation instead of extending effort
  indefinitely.
- **HTTP/1.1 first.** Native TLS is available behind the optional `tls`
  feature. HTTP/2 over TLS or prior-knowledge h2c is available behind the
  optional `http2` feature; HTTP/3 over QUIC is available behind the optional
  `http3` feature. HTTP/1.1 remains the default. Deployments can still
  terminate TLS at a proxy.

## Documents

- [ADR 0001: Engine boundary and fallback](docs/adr/0001-engine-boundary.md)
- [ADR 0002: Contract, schema, and error model](docs/adr/0002-contracts.md)
- [ADR 0003: Connection and buffer model](docs/adr/0003-connection-model.md)
- [ADR 0004: Performance gates and fallback policy](docs/adr/0004-performance-fallbacks.md)
- [ADR 0005: Node adapter boundary](docs/adr/0005-node-adapter.md)
- [ADR 0006: Peer disconnect, half-close, and handler cancellation](docs/adr/0006-peer-disconnect.md)
- [ADR 0007: Schema metadata lowering and the TypeScript client](docs/adr/0007-schema-metadata-and-client.md)
- [ADR 0008: Rust v1 constraints, built-ins, and gate disposition](docs/adr/0008-rust-v1-hardening.md)
- [ADR 0009: Node adapter handoff and validation boundary](docs/adr/0009-node-adapter-handoff.md) (superseded by ADR 0010)
- [ADR 0010: Node adapter Node-native HTTP fallback](docs/adr/0010-node-adapter-node-native-fallback.md)
- [ADR 0011: TLS and HTTP/2 implementation foundations](docs/adr/0011-tls-http2-foundations.md)
- [ADR 0012: M6 transport API, limits, and compatibility](docs/adr/0012-m6-transport-api-and-limits.md)
- [ADR 0013: Node adapter TLS and HTTP/2](docs/adr/0013-node-adapter-tls-http2.md)
- [ADR 0014: Wave 1 routing, middleware, and inputs](docs/adr/0014-wave1-routing-middleware-and-inputs.md)
- [ADR 0015: Wave 2 production web essentials](docs/adr/0015-wave2-production-web-essentials.md)
- [ADR 0016: Wave 3 API export, OpenAPI, and observability](docs/adr/0016-wave3-openapi-metrics-and-docs.md)
- [ADR 0017: Wave 4 streaming I/O, uploads, and WebSockets](docs/adr/0017-wave4-streaming-uploads-and-websockets.md)
- [ADR 0018: Wave 5 batteries, CLI, and official integrations](docs/adr/0018-wave5-batteries-cli-and-integrations.md)
- [ADR 0019: Post-Wave 5 follow-up hardening](docs/adr/0019-wave5-follow-up-hardening.md)
- [ADR 0020: Opt-in HTTP/3 over QUIC](docs/adr/0020-http3-over-quic.md)
- [ADR 0021: Batteries completion and auth hardening](docs/adr/0021-batteries-completion-and-auth-hardening.md)
- [ADR 0022: Typed multipart file fields](docs/adr/0022-typed-multipart-file-fields.md)
- [ADR 0023: Private cookies](docs/adr/0023-private-cookies.md)
- [ADR 0024: WebSockets over HTTP/2](docs/adr/0024-websockets-over-http2.md)
- [ADR 0025: Content negotiation helpers](docs/adr/0025-content-negotiation.md)
- [ADR 0026: Static-file RFC completeness](docs/adr/0026-static-file-rfc-completeness.md)
- [ADR 0027: Request-limit middleware](docs/adr/0027-request-limit-middleware.md)
- [ADR 0028: SQLx-backed session store](docs/adr/0028-sqlx-session-store.md)
- [ADR 0029: Flash messages](docs/adr/0029-flash-messages.md)
- [ADR 0030: TLS SNI and certificate reload](docs/adr/0030-tls-sni-and-certificate-reload.md)
- [ADR 0031: Optional ACME companion crate](docs/adr/0031-optional-acme-companion.md)
- [ADR 0032: OpenAPI UI presets](docs/adr/0032-openapi-ui-presets.md)
- [ADR 0033: XML, YAML, and MessagePack bodies](docs/adr/0033-xml-yaml-messagepack-bodies.md)
- [ADR 0034: Post-1.0 release follow-up and protocol hardening](docs/adr/0034-release-followup-hardening.md)
- [ADR 0035: Node adapter full-parity architecture](docs/adr/0035-node-adapter-full-parity-architecture.md)
- [ADR 0036: Node adapter native transport gate exception](docs/adr/0036-node-adapter-native-transport-exception.md)
- [ADR 0047: Embedded developer panel](docs/adr/0047-developer-panel.md)
- [ADR 0048: Developer workflow CLI, starter panel, and drift checks](docs/adr/0048-developer-workflow-cli.md)
- [ADR 0049: Developer workflow expansion](docs/adr/0049-developer-workflow-expansion.md)
- [ADR 0050: Developer workflow follow-through](docs/adr/0050-developer-workflow-follow-through.md)
- [ADR 0051: Battery composition and full-stack expansion](docs/adr/0051-battery-composition-and-full-stack.md)
- [ADR 0052: Platform-layer foundations](docs/adr/0052-platform-layer-foundations.md)
- [ADR 0053: Wave-one observability, derive, tenancy, clock, and runtime foundations](docs/adr/0053-wave-one-observability-tenancy-runtime.md)
- [ADR 0054: Opt-in outbound SSRF policy and circuit breaker](docs/adr/0054-ssrf-policy-and-circuit-breaker.md)
- [ADR 0055: B2B authentication hardening and reliable outbound webhooks](docs/adr/0055-b2b-auth-and-reliable-webhooks.md)
- [ADR 0056: Wave-three ecosystem and application services](docs/adr/0056-wave-three-ecosystem-services.md)
- [ADR 0057: Wave-four operations adapters and gated bets](docs/adr/0057-wave-four-operations-adapters.md)
- [ADR 0058: 1.1.0 correctness foundations](docs/adr/0058-one-point-one-correctness-foundations.md)
- [ADR 0059: SAML 2.0 service provider companion](docs/adr/0059-saml-service-provider.md)
- [ADR 0060: 1.1.0 verification gates](docs/adr/0060-one-point-one-verification.md)
- [ADR 0061: SQLx clock parity, readiness grace, and middleware introspection](docs/adr/0061-sqlx-clock-readiness-and-middleware-introspection.md)
- [ADR 0062: Housekeeping and maintenance tasks](docs/adr/0062-housekeeping-and-maintenance-tasks.md)
- [Which crate do I use?](docs/which-crate.md)
- [Middleware ordering and placement](docs/middleware-ordering.md)
- [Learning path and tutorials](docs/tutorials/README.md)
- [Bookmarks write-along reference](tutorials/bookmarks/README.md)
- [CLI guide](docs/cli.md)
- [Official integrations](docs/integrations.md)
- [Cookbook](docs/cookbook.md)
- [Batteries and feature reference](docs/batteries.md)
- [Recipes and playbooks](docs/recipes.md)
- [Billing and subscription entitlements](docs/billing.md)
- [Compile-tested examples](crates/keldstone-docs-examples/README.md)
- [Compatibility and feature matrix](docs/compatibility.md)
- [Verification matrix](docs/verification-matrix.md)
- [Stability and compatibility policy](docs/stability.md)
- [Security and operations checklist](docs/security.md)
- [Security policy](SECURITY.md)
- [Provider and backend recipes](docs/providers.md)
- [Deployment guide](docs/deployment.md)
- [Release checklist](docs/release.md)
- [Contributing guide](CONTRIBUTING.md)
- [Code of Conduct](CODE_OF_CONDUCT.md)
- [Post-M6 roadmap](docs/post-m6-roadmap.md)
- [HTTP/1.1 requirements matrix](docs/http11-requirements.md)
- [HTTP/2 requirements matrix](docs/http2-requirements.md)
- [M6 TLS/HTTP2 plan](docs/m6-tls-http2-plan.md)
- [Limitations and non-goals](docs/limitations.md)
- [Rust framework guide](docs/framework.md)
- [Developer panel guide](docs/panel.md)
- [Typed TypeScript client guide](docs/client.md)
- [Node.js adapter guide](docs/node-adapter.md)
- [Node adapter full-parity roadmap](docs/node-parity-roadmap.md)
- [Benchmarks and release performance reports](docs/benchmarks.md)
- [Benchmarks](benchmarks/README.md)
- [M1 engine gate report](benchmarks/results/2026-12-25-m1-engine-gate.md)
- [M4 Rust v1 gate report](benchmarks/results/2026-12-25-m4-rust-v1-gate.md)
- [M5 Node adapter gate report](benchmarks/results/2026-12-25-m5-node-adapter-gate.md)
- [M5 Node adapter resource-capped recheck](benchmarks/results/2026-12-26-m5-node-adapter-resource-capped.md)
- [Performance protocol and Phase 0 status](benchmarks/performance-protocol.md)
- [TLS/HTTP2 performance protocol](benchmarks/tls-http2-performance-protocol.md)
- [TLS/HTTP2 tooling readiness](benchmarks/results/2026-12-26-tls-http2-readiness.md)
- [Performance Phase 0 readiness](benchmarks/results/2026-12-26-performance-phase0-readiness.md)
- [Changelog](CHANGELOG.md)

## Workspace

| Path | Purpose |
|---|---|
| `crates/keldstone` | Public facade (`keldstone` package, `keldstone` library): context, guards/layers, handlers, and server lifecycle |
| `crates/keldstone-core` | Router, typed input contracts, validation, and Problem Details |
| `crates/keldstone-http` | HTTP/1.1 engine, limits, raw dispatch, and feature-gated TLS/HTTP2/HTTP3 transports |
| `crates/keldstone-derive` | Input contract decode and schema metadata derive (`keldstone-derive` package) |
| `crates/keldstone-cli` | `keldstone-cli` package / `keldstone` command: project creation, dev loop, route/contract export, generators, DB/worker admin delegation, and upgrade diagnostics |
| `crates/keldstone-jobs` | Durable background jobs, retries, scheduling, maintenance tasks, queue-level concurrency/rate limits, SQL/Redis backends, worker handles, and outbox events |
| `crates/keldstone-mail` | Validated messages, SMTP/HTTP transports, queued delivery, and bounded activity summaries |
| `crates/keldstone-notify` | Channel-neutral notification fan-out to email, signed webhooks, and Slack |
| `crates/keldstone-auth-session` | Account sessions, verification/reset/magic-link flows, remember-me, and optional audit hooks |
| `crates/keldstone-auth-sqlx` | Fixed-schema SQLx stores for auth sessions, API keys, and supporting tables |
| `crates/keldstone-auth-oauth` | Authorization-code + PKCE OAuth/OIDC clients |
| `crates/keldstone-auth-passkey` | Passkey registration/authentication ceremonies over webauthn-rs |
| `crates/keldstone-auth-jwt` | JWT/JWKS verification and authentication middleware |
| `crates/keldstone-auth-password` | Argon2id password hashing |
| `crates/keldstone-authz-casbin` | Optional Apache Casbin authorization adapter |
| `crates/keldstone-auth-api-key` | API keys/PATs, scope guards, middleware, and current-user management routes |
| `crates/keldstone-auth-totp` | TOTP enrollment/verification, encrypted secrets, and recovery codes |
| `crates/keldstone-auth-sso` | Enterprise per-organization OIDC SSO connections, domain discovery, JIT provisioning, and admin routes |
| `crates/keldstone-auth-saml` | Enterprise per-organization SP-initiated SAML Web SSO, SP metadata generation, and admin routes |
| `crates/keldstone-scim` | SCIM 2.0 user/group provisioning with per-organization bearer tokens |
| `crates/keldstone-auth-ui` | Embedded login/account UI for the JSON auth routes |
| `crates/keldstone-audit` | Append-only audit events with bounded memory and optional SQLx storage |
| `crates/keldstone-pubsub` | Local/Redis/Postgres pub/sub, presence, and SSE/WebSocket bridges |
| `crates/keldstone-storage` | Local/memory/OpenDAL object storage, signed upload/download helpers, and streaming |
| `crates/keldstone-config` | Layered typed configuration, environment overrides, redacted secrets, and reload support |
| `crates/keldstone-sqlx` | SQLx pool wrapper, migrations/reporting, pagination, session store, opt-in query spans, and pool-readiness helpers |
| `crates/keldstone-seaorm` | Optional SeaORM adapter over the application's SQLx database |
| `crates/keldstone-stack` | Typed `AppContext`, service registry, lifecycle hooks, scopes, companion wiring, and the optional housekeeping bundle |
| `crates/keldstone-testkit` | Temporary directories, service overrides, fixtures, redaction, and mock HTTP upstreams |
| `crates/keldstone-webhook` | Inbound signed webhook verification middleware |
| `crates/keldstone-webhooks` | Reliable outbound customer webhook subscriptions, rotation, retries, and dead-lettering |
| `crates/keldstone-telemetry` | Optional tracing/OpenTelemetry setup, OTLP exporters, and shutdown guards |
| `crates/keldstone-tenancy` | Optional tenant resolution middleware |
| `crates/keldstone-flags` | Static and runtime-reloadable feature flags with allow/deny and percentage rollouts |
| `crates/keldstone-tower` | Optional buffered Tower service bridge for Keldstone raw routes |
| `crates/keldstone-cache` | Typed TTL cache with tags, stale-while-revalidate, singleflight, and optional Redis stores plus distributed singleflight |
| `crates/keldstone-lease` | Fenced coordination leases with memory, PostgreSQL, and Redis backends, including ownership checks |
| `crates/keldstone-i18n` | Locale negotiation, JSON/TOML catalogs, and localized Problem Details/auth/template hooks |
| `crates/keldstone-lambda` | Buffered AWS Lambda/API Gateway adapter over in-process app invocation |
| `crates/keldstone-orgs` | Organizations, memberships, invitations, role guards, lifecycle operations, and SQLx/memory stores |
| `crates/keldstone-client-gen` | Rust and Python generated clients from manifest v6/OpenAPI 3.1 |
| `crates/keldstone-docs-examples` | Compile-tested/runnable examples backing the documentation |
| `tutorials/bookmarks` | Guided write-along reference app and tests (workspace member, unpublished) |
| `crates/keldstone-templates` | Askama/MiniJinja response helpers and Vite asset integration |
| `crates/keldstone-panel` | Optional embedded developer panel for route exploration and request testing |
| `crates/keldstone-acme` | Optional experimental HTTP-01 ACME provisioning for the native TLS reloader |
| `crates/keldstone-redis` | Official opt-in Redis stores for sessions, rate limits, idempotency, response caching, and login lockout |
| `crates/keldstone-http-client` | Optional outbound HTTP client with bounded responses, retries, safe errors, and opt-in SSRF URL policy |
| `crates/keldstone-trace` | Small W3C Trace Context helpers shared across Keldstone crates |
| `crates/keldstone-clock` | Injectable system/manual clock for deterministic expiry and throttle tests |
| `crates/keldstone-node` | Experimental N-API bridge from the M5 Node adapter spike |
| `crates/keldstone-node-native` | Experimental native Node transport addon for the Node adapter |
| `packages/client` | `keldstone-client` fetch runtime and `keldstone-client-gen` TypeScript generator |
| `packages/node` | `keldstone-node` Node-native TypeScript adapter (HTTP/HTTPS/HTTP2) and Standard Schema validation |
| `benchmarks` | Baseline servers and benchmark tooling |
| `fuzz` | Coverage-guided targets for protocol parsers, multipart, crypto tokens, URL policy, and path normalization |
| `docs` | ADRs, protocol scope, and recorded results |

## License

Keldstone is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you shall be dual licensed as above, without any additional terms or
conditions.

## Development

Contributions are welcome. Read the [contributing guide](CONTRIBUTING.md) and
[Code of Conduct](CODE_OF_CONDUCT.md); report security problems privately through
the [security policy](SECURITY.md).

`rust-toolchain.toml` selects the current stable toolchain. CI pins the
versions used for recorded checks and benchmarks.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p keldstone-http --features fuzz
cargo check -p keldstone-http --features fuzz,http2
cargo check -p keldstone --features fuzz
cargo check -p keldstone-storage --features fuzz
cargo check -p keldstone-http-client --features fuzz
cargo check --manifest-path fuzz/Cargo.toml --bins
cargo test -p keldstone-http --features tls,http2
cargo test -p keldstone --features tls,http2
cargo test -p keldstone --test http3 --features http3
cargo test -p keldstone-redis --all-features
bash scripts/test-starters.sh
bash scripts/test-starters.sh --release
pnpm install
bash scripts/test-consumers.sh
bash scripts/h2spec.sh

pnpm --filter keldstone-client test
pnpm --filter keldstone-client test:e2e
pnpm --filter keldstone-node test
```

`scripts/h2spec.sh` downloads the checksum-pinned h2spec 2.6.0 Linux binary
and runs strict HTTP/2 conformance against the h2c example server.
`scripts/test-consumers.sh` is the packaged consumer acceptance gate. It
packages every publishable crate, builds three application fixtures against
the unpacked package artifacts, typechecks and runs a generated TypeScript
client against the real Rust API, and skips live PostgreSQL/Redis assertions
unless their URLs are supplied. See
[fixtures/consumers/README.md](fixtures/consumers/README.md) for fixture
coverage, service variables, and the offline/CI commands.
The Redis store tests exercise a live server when `KELDSTONE_REDIS_URL` is set
and otherwise skip those integration assertions.

Coverage-guided fuzzing uses the standalone `fuzz/` crate; see
[fuzz/README.md](fuzz/README.md) for the nightly setup and commands.

HTTP/1.1 conformance and performance work is tracked in
[docs/http11-requirements.md](docs/http11-requirements.md) and
[benchmarks/README.md](benchmarks/README.md).
