# Post-M6 Keldstone roadmap

- Status: Waves 1–5, follow-up hardening, HTTP/3, and framework-gap follow-up implemented
- Scope: Rust framework first; Node adapter parity remains a separate track

## Goal

Make Keldstone complete for normal backend teams without turning the default
build into a monolithic dependency graph. Core HTTP framework ergonomics belong
in the framework; batteries are delivered as opt-in features, an opt-in
`batteries` bundle, starter templates, and separate official integrations.

The existing flat-route typed path, HTTP/1.1 allocation budget, TLS/HTTP2
features, contract manifest, RFC 9457 errors, CORS/request-id/gzip/tracing, and
Node adapter remain the baseline. No performance claim is published without a
pre-registered dedicated-host run.

## Wave 1 — Core composition and contract DX (implemented)

See [ADR 0014](adr/0014-wave1-routing-middleware-and-inputs.md) for the API and
ordering decisions.

- Route groups/nesting and route-agnostic `App`/`Group` middleware.
- Route names and metadata.
- Typed header/cookie inputs, wire-name overrides, allow-list constraints, and
  optional `pattern`/`format`/`garde` body validation.
- `Text`/`Html`/`Bytes`/`Redirect` response helpers and error hooks.
- Optional `testing` feature with `TestClient`/`TestServer`.
- `keldstone::prelude`.

The existing flat and grouped typed static-GET allocation gates remain at one
erased endpoint future per request.

## Wave 2 — Production web essentials (implemented)

See [ADR 0015](adr/0015-wave2-production-web-essentials.md) for the API,
security, and bounded-state decisions. Implemented features are optional
`static-files`, `cookies`, `sessions`, `csrf`, `auth`, `security`,
`rate-limit`, and `sse` features.

- Streaming static-file service with ETag/Last-Modified, conditional requests,
  ranges, precompressed variants, SPA fallback, and traversal protection.
- Cookie jar, signed cookies, server-side sessions, CSRF, auth extractors
  (Basic/Bearer/API key), security headers, bounded rate limiting, and
  trusted-proxy/client-IP handling.
- SSE response/event helper with keep-alive and backpressure.

## Wave 3 — API documentation and operations (implemented)

See [ADR 0016](adr/0016-wave3-openapi-metrics-and-docs.md) for the contract,
OpenAPI, metrics, health, and OpenTelemetry decisions. Manifest v2 was additive
at Wave 3; the follow-up adds generated-client consumption.

- OpenAPI 3.1 export from the unified contract model, route metadata, error
  schemas, and docs UI.
- Contract manifest v2 for constraints and header/cookie fields, coordinated
  with generated-client releases.
- Low-cardinality metrics/histograms, health/readiness helpers, and optional
  OpenTelemetry integration.

## Wave 4 — Streaming I/O and real-time (implemented)

See [ADR 0017](adr/0017-wave4-streaming-uploads-and-websockets.md). Streaming
request bodies and streaming compression are runtime opt-ins; `multipart` and
`websocket` are Cargo features. WebSockets were introduced over HTTP/1.1/TLS;
HTTP/2 extended CONNECT was added later by [ADR 0024](adr/0024-websockets-over-http2.md).

- Explicit streaming request-body API, multipart/uploads with bounded spooling,
  and optional streaming compression.
- WebSocket H1/TLS upgrades with limits and backpressure; H2 extended CONNECT
  was added later by ADR 0024.
- Cooperative cancellation for streams and upgrades.

## Wave 5 — Batteries-included developer platform (implemented)

See [ADR 0018](adr/0018-wave5-batteries-cli-and-integrations.md). The
`batteries` meta-feature, `keldstone` CLI with starter templates, official SQLx
and template crates, cookbook, and deployment guide are in place.

- `batteries` meta-feature and starter templates.
- `keldstone` CLI (`new`, `dev`, `routes`, OpenAPI export, client generation) and
  starter templates.
- Official SQLx and template integrations, cookbook, and deployment examples.

## Follow-up hardening (implemented)

See [ADR 0019](adr/0019-wave5-follow-up-hardening.md). This closes the
post-Wave-5 gaps without changing the default request path:

- starter/CLI CI smoke checks, new fuzz target, and error-path tests;
- manifest-v2 consumption and constraint checks in generated TypeScript
  clients;
- OpenAPI auth security schemes and inherited group tags;
- a full-stack SQLx/Askama starter;
- opt-in Redis shared stores and request tracing spans;
- managed WebSocket subprotocol/idle/heartbeat support and multipart async
  readers.

## HTTP/3 over QUIC (implemented)

See [ADR 0020](adr/0020-http3-over-quic.md). Server-side HTTP/3 is an opt-in
feature with a UDP QUIC endpoint alongside the TCP listener, TLS 1.3, shared
framework dispatch and limits, streaming bodies where configured, streaming
responses, and graceful shutdown. WebTransport, extended CONNECT, server push,
0-RTT, trailer visibility, and external HTTP/3 conformance/performance claims
remain out of scope.

## Framework-gap follow-up (implemented)

A follow-up closed the framework feature gaps beyond the post-M6 roadmap:

- **C1** fallback routes, method-not-allowed handlers, and status handlers
  (implemented in `fallback.rs`).
- **C2** typed multipart file fields and manifest v3
  ([ADR 0022](adr/0022-typed-multipart-file-fields.md)).
- **C3** authenticated private cookies
  ([ADR 0023](adr/0023-private-cookies.md)).
- **C4** WebSockets over HTTP/2 extended CONNECT
  ([ADR 0024](adr/0024-websockets-over-http2.md)).
- **C5** content negotiation helpers
  ([ADR 0025](adr/0025-content-negotiation.md)).
- **L1** static-file multipart ranges, `If-Range`, and directory listings
  ([ADR 0026](adr/0026-static-file-rfc-completeness.md)).
- **L2** request concurrency, timeout, and body limits
  ([ADR 0027](adr/0027-request-limit-middleware.md)).
- **L3** SQLx-backed session store
  ([ADR 0028](adr/0028-sqlx-session-store.md)).
- **L4** session-backed flash messages
  ([ADR 0029](adr/0029-flash-messages.md)).
- **L5** SNI and certificate reload
  ([ADR 0030](adr/0030-tls-sni-and-certificate-reload.md)).
- **L6** optional HTTP-01 ACME companion crate
  ([ADR 0031](adr/0031-optional-acme-companion.md)).
- **L7** Scalar, ReDoc, and Swagger UI OpenAPI presets
  ([ADR 0032](adr/0032-openapi-ui-presets.md)).
- **L8** optional XML, YAML, and MessagePack body formats
  ([ADR 0033](adr/0033-xml-yaml-messagepack-bodies.md)).
- **Post-1.0 follow-up** licensing/package metadata, starter/CLI manifest v3
  export, streaming body budgets, route produces/consumes constraints, mTLS
  helpers, OpenAPI SRI/nonce helpers, SQLx cleanup and driver tests, and ACME
  custom-root/Pebble coverage
  ([ADR 0034](adr/0034-release-followup-hardening.md)).
- **Core expansion follow-ups** safe route catalog and named-route URLs,
  metrics/tracing ergonomics, typed WebSocket routes and clients, typed NDJSON
  streaming request bodies and clients, manifest v5, and CSRF form tokens
  ([ADR 0043](adr/0043-route-catalog-named-urls-and-observability.md),
  [ADR 0044](adr/0044-typed-websocket-routes.md),
  [ADR 0045](adr/0045-typed-ndjson-streaming-request-bodies.md),
  [ADR 0046](adr/0046-csrf-form-tokens-and-edge-scope.md)).
- **Developer panel** optional `keldstone-panel` companion crate with embedded
  route explorer, same-origin request tester, streaming viewer, and exports
  ([ADR 0047](adr/0047-developer-panel.md)).
- **Developer workflow** catalog-aware CLI/exporters, opt-in starter panel,
  restarting `keldstone dev`, and generated-client drift checks
  ([ADR 0048](adr/0048-developer-workflow-cli.md)).
- **Developer workflow expansion** typed errors/manifest v6, explain/contract
  diff/check, generators, stack/testkit, auth UI, asset helpers, webhook and
  telemetry/tenancy/flags companions, and bounded panel history
  ([ADR 0049](adr/0049-developer-workflow-expansion.md)).
- **Developer workflow follow-through** source/deprecation metadata, stack and
  fullstack starters, testkit fixtures, panel WebSocket/saved requests, client
  watch/error aliases, secret providers, and OTLP trace export
  ([ADR 0050](adr/0050-developer-workflow-follow-through.md)).
- **Battery composition and full-stack expansion** `--with` batteries, Vite
  dev sidecar, panel runtime/request log/jobs, OAuth/passkey UI, OTLP
  metrics/logs, request scopes, reloadable config, and CRUD/admin scaffolding
  ([ADR 0051](adr/0051-battery-composition-and-full-stack.md)).
- **Node adapter full parity** committed program targeting `keldstone-node` 1.0:
  shared TypeScript application layer, Node-native fallback, native-engine
  transport for protocol parity and HTTP/3
  ([ADR 0035](adr/0035-node-adapter-full-parity-architecture.md),
  [roadmap](node-parity-roadmap.md)).

Deliberately deferred edges are recorded in the ADRs and
[limitations](limitations.md); they are not unfinished roadmap items.

## Cross-cutting guardrails

- New heavy dependencies are opt-in features or separate official crates; the
  default build stays lean.
- No unsafe code, no hand-rolled cryptographic/protocol primitives, and bounded
  memory for middleware stores, uploads, sessions, rate limits, and queues.
- Existing H1/TLS/HTTP2 allocation and protocol gates remain mandatory.
  Streaming/upload/WebSocket work registers dedicated protocols before any
  throughput claim. HTTP/3 has integration coverage but no external
  conformance or dedicated-host performance gate yet.
- Every feature ships with tests, examples, guide/cookbook documentation, and
  CI feature-matrix coverage.

## Non-goals

An in-house ORM, admin panel, background-job scheduler, email system,
GraphQL/gRPC stack, OAuth/OIDC server, or template engine are not core
framework work. They remain ecosystem or later official integrations. HTTP/3
is opt-in and intentionally narrow; WebTransport and HTTP/3-specific protocol
extensions remain separate concerns.
