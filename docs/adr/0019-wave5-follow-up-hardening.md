# ADR 0019: Post-Wave 5 follow-up hardening

- Status: Accepted
- Date: 2026-12-26
- Scope: Follow-up gaps after post-M6 Wave 5
- Related: [ADR 0015](0015-wave2-production-web-essentials.md), [ADR 0016](0016-wave3-openapi-metrics-and-docs.md), [ADR 0017](0017-wave4-streaming-uploads-and-websockets.md), [ADR 0018](0018-wave5-batteries-cli-and-integrations.md)

## Context

Wave 5 completed the batteries-included workflow, but several follow-up gaps
remained: generated starters were not compiled in CI, the TypeScript generator
still consumed only manifest v1, OpenAPI had no auth security schemes or
group-level tags, there was no full-stack starter, the shared stores and
tracing bridge were incomplete, and the WebSocket/multipart surfaces lacked
some production conveniences. These gaps are addressed without changing the
default request path, the H1 allocation budget, or the opt-in dependency
boundary.

## Decisions

### CI, fuzz, and error paths

- CI runs `scripts/test-starters.sh`, which builds the CLI, scaffolds the
  `api`, `web`, and `full` templates, rewrites their Keldstone dependencies to
  local paths, compiles them, and exercises `routes`, `openapi`, and `client`.
- The fuzz workspace adds a `websocket_handshake` target alongside the
  existing H1/body/query/H2 targets.
- Wave 4 tests cover malformed multipart bodies and unsupported WebSocket
  versions; integration crates cover template render failures and safe SQLx
  error mapping.

### Manifest v2 client consumption

- `keldstone-client` and `keldstone-client-gen` accept manifest versions 1 and 2.
  Version 1 remains supported for compatibility.
- Version 2 generates header and cookie input fields, applies them in the
  runtime, and emits client-side checks for field constraints. Validation
  failures throw `ClientValidationError` with the field name.
- The generated client keeps the existing path/query/body transport and uses
  the same schema subset. Repeated header/cookie inputs are appended/repeated,
  and repeated query/field constraints apply to arrays as documented.
- Starter exporters now emit manifest v2 by default. The CLI still accepts
  v1 manifests and generated clients, and the generator's v1 fixture and
  Rust-to-TypeScript E2E coverage remain.

### OpenAPI auth and group metadata

- Official `BearerToken`, `BasicCredentials`, and `ApiKey` input fields
  produce OpenAPI security schemes and operation requirements. This is
  inferred by the `Input` derive for the canonical auth type names, including
  optional auth fields; custom auth types are not inferred.
- Group and nested-group tags are inherited by subsequently registered routes
  and flow into route metadata, manifest v2, and OpenAPI tags.
- OpenAPI still excludes raw/text responses and HEAD/OPTIONS routes. HTTP/2
  extended CONNECT and generic WebSocket extension negotiation remain outside
  this follow-up.

### Full-stack starter

- `keldstone new <name> --template full` scaffolds an SQLx SQLite pool, an
  Askama-rendered index page, a typed `/api/users` JSON route, a migration,
  and the existing export/Docker conventions.
- The starter runs its migration and a seed row at startup for a zero-config
  in-memory demo. Production deployments should move migrations to their own
  deploy step and configure a persistent `DATABASE_URL`.

### Redis stores and observability

- The new `keldstone-redis` crate uses a `redis::aio::ConnectionManager` and
  provides `RedisSessionStore` and `RedisRateLimitStore`. Both are
  namespace-prefix configurable and opt in through their own features.
- Rate limiting now has a public `RateLimitStore` trait plus a decision/error
  type; `RateLimit::with_store` accepts a custom store. Store errors fail open
  for rate limiting. The default limiter remains the bounded in-memory store.
- Requests traced with `TracingConfig` now open a `keldstone.request` span with
  method, path, request id, response status, and latency fields. Applications
  can bridge these spans with a `tracing-opentelemetry` subscriber; no SDK or
  exporter is bundled. Request ids continue to be exposed through extensions,
  response headers, events, and span fields.

### WebSocket and multipart conveniences

- `accept_with_options` and `WebSocketOptions` add server-preferred
  subprotocol selection, idle timeouts, heartbeats, and managed `recv`/`send`
  helpers while retaining `accept`/`accept_with_config` for raw Tungstenite
  streams.
- Multipart forms add named field/file accessors and `Upload::open` for
  pass-through async reading; uploads remain bounded memory/temp-file
  spooling.

## Consequences

- The default Keldstone build and request path are unchanged; the Redis crate,
  full starter, and new WebSocket/multipart APIs are opt-in.
- Generated clients gain v2 metadata and local constraint checks, but still do
  not validate responses at runtime.
- Redis integration is a single connectivity manager per store, not cluster or
  Sentinel discovery.
- No performance claim is added; the existing H1 allocation and protocol gates
  remain required.
