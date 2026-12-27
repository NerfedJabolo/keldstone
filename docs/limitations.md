# Limitations and non-goals

This page records the known limitations of the M6 Rustify release, the Node
adapter TLS/HTTP2 follow-up, post-M6 Waves 1–5, and the follow-up transports.
The [M6 plan](m6-tls-http2-plan.md),
[framework guide](framework.md), [Node adapter guide](node-adapter.md), and
[HTTP/2 requirements](http2-requirements.md), plus
[ADR 0014](adr/0014-wave1-routing-middleware-and-inputs.md) and
[ADR 0015](adr/0015-wave2-production-web-essentials.md) and
[ADR 0016](adr/0016-wave3-openapi-metrics-and-docs.md) and
[ADR 0017](adr/0017-wave4-streaming-uploads-and-websockets.md) and
[ADR 0018](adr/0018-wave5-batteries-cli-and-integrations.md), remain the
detailed references. Follow-up gaps 3–8 are covered by
[ADR 0019](adr/0019-wave5-follow-up-hardening.md). HTTP/3 over QUIC is covered
by [ADR 0020](adr/0020-http3-over-quic.md). The batteries completion and auth
follow-up is covered by
[ADR 0021](adr/0021-batteries-completion-and-auth-hardening.md).

## Transport and protocol

- HTTP/1.1 cleartext remains the default. Native TLS, HTTP/2, and HTTP/3 are
  opt-in cargo features (`tls`, `http2`, `http3`).
- The TLS convenience API supports TLS 1.2 and 1.3, a default certificate,
  exact and single-label wildcard SNI, atomic certificate reload through
  `CertificateReloader`, and required client authentication with a supplied CA
  bundle through `TlsConfig::from_pem_with_client_ca` or
  `TlsConfig::from_reloader_with_client_ca`; reload affects new connections
  (including HTTP/2 and HTTP/3), while established connections keep their
  handshake certificate. Other client-verification policies require
  `TlsConfig::from_rustls`. TLS 1.0/1.1, 0-RTT, automatic OCSP fetching/refresh,
  and automatic certificate file watching are not provided; attach DER OCSP
  responses with `CertificateReloader::set_default_ocsp` and schedule
  `reload_*_pem_files` from deployment tooling.
- HTTP/2 is available over TLS with ALPN `h2`/`http/1.1` fallback, or as a
  prior-knowledge h2c listener. There is no protocol sniffing and no HTTP/1.1
  `Upgrade: h2c`.
- Server push, priority scheduling, plain CONNECT, and HTTP/2 request-trailer
  visibility for streaming bodies are outside the current surface. Buffered
  request trailers and response trailers are supported through the trailer
  APIs; streaming request trailers are not exposed. Extended CONNECT is used
  for HTTP/2 WebSockets when the `websocket-http2` feature is enabled; HTTP/3
  WebSockets remain unsupported. HTTP/1.1 WebSocket upgrades and opt-in
  streaming request bodies are Wave 4 features; opt-in request-body streaming
  also works on HTTP/2.
- A per-stream `header_read` timeout has no direct h2 equivalent. M6 accepts
  the slow-HEADERS gap with header-list, stream, connection, idle, and
  handshake limits; see [the accepted limitation](http2-requirements.md#accepted-limitation-slow-headers).
- Peer `RST_STREAM` stops response delivery, but cancellation of an
  already-running handler remains deferred to the existing framework timeout
  behavior.
- HTTP/3 is served over QUIC/UDP on the same port as the TCP listener when
  configured. It requires TLS 1.3 and does not implement WebTransport,
  extended CONNECT, server push, advanced
  QUIC transport tuning, or informational responses (`Expect` receives 417).
  QUIC 0-RTT is opt-in and only `GET`/`HEAD`/`OPTIONS` early requests are
  dispatched; other early requests receive 425 Too Early. `Alt-Svc` is exposed
  as the passive `AltSvc` response middleware, but no hostname/UDP discovery
  is performed. No external HTTP/3 conformance suite has been run, and no
  HTTP/3 performance claim is made.
- TLS/HTTP2 performance parity is not measured or claimed. The M6.4 baselines
  and dedicated-host gate protocol are in place, but the gate has not been
  executed and no optimization/fallback pass is authorized.

## Rust framework

- Group middleware applies only to routes registered after the layer call and
  not to automatic OPTIONS, 404, or 405 responses; app-level middleware covers
  those cases. Custom fallback/405 handlers and status handlers are app-wide,
  not path- or group-scoped; status handlers receive request metadata but not
  the request body.
- Input constraints cover numeric `min`/`max`, `String`/`Vec` length, and `in`
  allow-lists by default. `pattern`/`format` (email, UUID, IP) and nested
  `garde` body validation require the `validation` feature.
- Scalar constraints and header/cookie fields are emitted in manifest v2 and
  checked by the generated TypeScript client for the canonical metadata.
  Manifest v1 omits them, and the Rust server remains authoritative for all
  validation. Client checks are best-effort where Rust regex/format syntax
  does not translate exactly to JavaScript.
- Raw route handlers receive owned request snapshots rather than a borrowed
  zero-copy view.
- Request bodies are buffered by default. Streaming request bodies require
  `ServerConfig` opt-in and an explicit streaming raw route or the
  `streaming-input` typed NDJSON route; other typed/JSON bodies remain buffered.
  WebSockets are available over HTTP/1.1/TLS and, with
  `websocket-http2`, over HTTP/2 extended CONNECT; HTTP/3 WebSockets are not
  supported, and the original managed API has no extension negotiation.
  Subprotocol selection and managed idle-timeout/heartbeat sessions are
  available. Streamed multipart files use
  bounded memory/temp-file spooling with named accessors and async reader
  access. Typed URL-encoded and multipart form bodies cover text fields;
  typed multipart inputs also support top-level file fields (`#[input(file)]`)
  with bounded spooling. File fields inside nested serde body structs are not
  supported, and file uploads can still use the raw `MultipartForm`/`Upload`
  API. Typed WebSocket routes use managed sessions and JSON text messages
  (binary and typed `websocket-deflate` are not supported). WebSocket
  `permessage-deflate` is available
  through the opt-in `websocket-deflate` feature and the
  `accept_deflate_with_options` / `DeflateWebSocket` API (Soketto framing with
  the RFC 7692 `ws-pmd` negotiation and codec layer). The original managed
  Tungstenite API keeps its existing behavior without extension negotiation.
- Request trailers are exposed after a buffered body (`Request::trailers`,
  `RawRequest::trailers`) for HTTP/1.1 chunked, HTTP/2, and HTTP/3. Streaming
  request bodies do not expose trailers because the body is not complete when
  the handler starts. Response trailers are available on chunked HTTP/1.1,
  HTTP/2, and HTTP/3 responses; framing, hop-by-hop, authentication, content
  metadata, and cookie fields are ignored in trailer sections. HTTP/1.0
  responses ignore trailers.
- Response compression supports gzip, zlib-wrapped deflate, Brotli
  (`compression-brotli`), and Zstandard (`compression-zstd`), with opt-in
  streaming compression and skipped SSE. Request decompression
  (`request-decompression`) is bounded and removes `Content-Encoding` from the
  semantic request headers. The default compression policy remains gzip-only.
- Static files support single and multipart byte ranges and `If-Range`; at most
  16 ranges are honored (larger or malformed headers are ignored as a full
  response), and unsatisfiable ranges are coalesced when at least one range is
  satisfiable. Directory listings are opt-in, root-confined, and HTML/URL
  escaped. Precompressed siblings are assumed to be valid `.br`/`.gz` content.
- Sessions support absolute or sliding TTLs and a previous-key verification
  ring that re-signs old cookies with the current key. `MemorySessionStore` is
  in-process and bounded by entry count; Node also offers a generic
  `SqlSessionStore` for the Rust SQLx session table, while both the opt-in
  `rustify-redis` crate and Node `Redis*Store` adapters provide Redis-backed
  shared stores. Each store uses one
  `ConnectionManager`; Redis Cluster and Sentinel discovery are not provided.
  CSRF is session-backed: the configured header is always accepted, and an
  optional buffered URL-encoded form field can be enabled. Multipart/streaming
  forms require the header.
- Trusted-proxy handling supports exact peer IPs, CIDR networks, RFC 7239
  `Forwarded`, and the legacy `X-Forwarded-For`/`X-Forwarded-Proto` fallback
  when `Forwarded` is absent; malformed RFC chains fail closed. Rate limiting
  supports fixed-window, sliding-window-counter, and token-bucket policies in
  memory and Redis. Custom stores that do not implement an extended policy
  return a safe 500, while storage I/O failures keep the existing fail-open
  behavior.
- SSE includes a bounded `SseEventLog` replay helper and `Last-Event-ID`
  parsing; handlers compose replay events with their live stream.
- `TestClient`/`TestServer` require the optional `testing` feature.
- OpenAPI export covers schema-bearing typed routes; raw routes, raw/text
  responses, and HEAD/OPTIONS routes are excluded. Security schemes are
  inferred for canonical `BearerToken`, `BasicCredentials`, and `ApiKey`
  input fields; custom auth types can declare explicit security schemes and
  operation requirements through `OpenApiInfo::security_scheme` and
  `TypedRouteBuilder::security`. The built-in docs page is a compact
  self-contained viewer rather than a full Swagger UI/Redoc replacement.
- Authorization adds verified `Principal` guards, JWT/JWKS verification,
  Argon2id password hashing, and an optional Casbin adapter in separate
  crates. Generic JWT validation supports issuer/audience/expiry checks and
  static or remote JWKS. The optional `rustify-auth-jwt` `oidc` feature adds
  provider discovery and ID-token validation through `openidconnect`, with
  explicit nonce verification and safe asymmetric-algorithm filtering.
  Interactive OAuth/OIDC login flows and an authorization server are not
  included. The Node adapter provides equivalent JWT/JWKS/OIDC verification,
  bearer middleware, Argon2id password hashing, and Casbin route guards. The
  idempotency middleware uses buffered responses and supports
  memory or Redis stores; streaming responses and oversized responses are
  rejected rather than silently replayed.
- `rustify-acme` is an optional experimental HTTP-01 provisioner. It uses
  `instant-acme` and a `CertificateReloader` and accepts a custom root CA PEM for
  private/Pebble directories; an env-gated Pebble integration test is provided.
  It does not automate renewal scheduling, account storage, port-80 serving,
  TLS-ALPN-01, or DNS-01.
- Flash messages (`flash`) are session-backed strings with per-direction count
  and byte bounds; they require `Sessions` outside `Flash`, and there are no
  message categories or cross-tab delivery guarantees.
- Request-limit middleware (`request-limits`) applies at the request pipeline;
  `BodyLimit` checks declared and buffered lengths and installs a byte budget on
  streamed request bodies, so bodies without `Content-Length` fail with
  `RequestBodyError::TooLarge` once the budget is read. Streaming raw handlers
  must propagate that error to obtain the 413 Problem Details response.
  `ServerConfig::limits.max_body_bytes` remains the global pre-read guard and
  hard outer bound.
- XML, YAML, and MessagePack typed bodies and response wrappers are independent
  opt-in features using `quick-xml`, `yaml_serde`, and `rmp-serde`. Parsing is
  depth/DTD/trailing-data hardened and bounded by the engine body limit, but
  OpenAPI schemas remain JSON Schema approximations and generated TypeScript
  clients reject these formats; manifest export rejects those routes.
- OpenAPI UI presets (Scalar/ReDoc/Swagger UI) load upstream assets from
  configurable URLs. `OpenApiDocs::script_integrity`/`style_integrity` add
  Subresource Integrity attributes, and `OpenApiDocs::nonce` adds CSP nonce
  attributes, but the presets do not bundle assets or configure CSP for the
  application; the default `SecurityHeaders` CSP blocks viewers until the docs
  route or app allows the required origins.
- Content negotiation is an opt-in helper extension (`negotiation` feature).
  Route builders support `produces`/`consumes` constraints, 406/415 rejection,
  `Vary: Accept`, and route-scoped `Accepted`; handlers remain responsible for
  selecting among multiple response representations.
- Manifest v1–v4 remain supported; manifest v5 adds WebSocket and typed
  streaming-request metadata and is consumed by `rustify-client` and
  `rustify-client-gen`. Version 2 adds
  header/cookie fields, constraints, and route summary/description/tags. File
  fields require manifest v3; v1/v2 export rejects file-bearing routes. Manifest
  v4 adds response framing/media metadata; v5 adds `kind`, `requestStream`, and
  WebSocket message contracts. Starter templates export v2 by default and
  v3/v4/v5 through their flags; generated clients accept v1–v5. Group tags are
  inherited by later routes;
  group prefixes remain flattened into route paths.
- Metrics are route-template Prometheus metrics held in-process; they are not a
  multi-process aggregation store. Health checks are synchronous. OpenTelemetry
  metrics require the application to configure a global meter provider; no SDK
  or exporter is bundled. Tracing emits optional `rustify.request` spans and
  completion events with method, raw path, matched route template, request-id,
  status, and latency fields; OpenTelemetry tracing requires a subscriber layer
  such as `tracing-opentelemetry`. `App::serve_metrics` mounts the Prometheus
  handler as a GET route.
- `batteries` is an opt-in meta-feature and pulls the complete web dependency
  surface. The CLI `dev` command runs `cargo run` and is not a watcher. `new`
  supports the `api`, `web`, and `full` starters; the full starter runs its
  demo migration at startup.
- `rustify routes`/`openapi`/`client` rely on an explicit file or the starter
  `src/bin/export.rs` convention. Client generation requires Node.js and the
  `rustify-client` CLI; starters export manifest v2 by default and v3/v4/v5
  through their flags, while v1-v5 manifests remain accepted.
- `rustify-sqlx` is a thin pool wrapper with an optional SQL-backed session
  store (`sessions` feature, fixed `rustify_sessions` table, and
  `purge_expired()` cleanup); drivers, migrations, and transaction policy remain
  application-owned (the full starter provides one migration example). Optional
  `postgres`/`mysql` Cargo features enable env-gated driver integration tests.
  `rustify-templates` is a thin response layer; template loading/reloading and
  asset pipelines remain application or reverse-proxy concerns.
- Peer-FIN cancellation of an already-running handler is not implemented;
  when cooperative cancellation is enabled, handler timeout/panic and streaming
  response drop cancel the request `CancellationToken`.
- The generated client surface covers schema-bearing non-HEAD/OPTIONS routes;
  see the [client guide](client.md) for the supported schema subset.

## Node adapter

Full parity is now a committed program; the
[parity roadmap](node-parity-roadmap.md) and [ADR 0035](adr/0035-node-adapter-full-parity-architecture.md)
define the architecture and release gates. The items below are current
`rustify-node` 0.2.0 limitations, not the final target.

- Request bodies are buffered by default; raw routes can opt into streaming
  request bodies (`bodyStream`) and multipart forms stream when they are not
  decompressed or already buffered by middleware. Typed buffered request bodies
  remain buffered. Streaming responses, SSE, content negotiation, CORS, security
  headers, trusted-proxy resolution, static files, cookie jars, sessions, CSRF,
  flash messages, cooperative cancellation tokens, rate limiting, auth
  extractors, principals and authorization guards, health checks, Prometheus
  metrics, request tracing, response caching, idempotency, explicit route
  contracts and manifest exports, OpenAPI 3.1 generation, OpenAPI HTML docs
  viewers, testing helpers, HTTP/1.1 and HTTP/2 extended-CONNECT WebSocket
  routes, buffered and opt-in streaming response compression, and buffered
  request decompression are available. Native preview HTTP/2 WebSocket
  forwarding and HTTP/3 trailer coverage remain documented exceptions. Optional OpenTelemetry
  metrics and request spans are available without bundling an SDK or exporter.
- The HTTP stack is Node's. Rust-engine-specific header limits, timeout phases,
  parser error codes, and HTTP/1.0 edge behavior do not carry over.
- TLS and HTTP/2 use Node's built-in servers and OpenSSL/HTTP/2 stack.
  Cleartext HTTP/2 is prior-knowledge h2c only; secure HTTP/2 enables HTTP/1.1
  ALPN fallback. HTTP/2 pseudo-headers are not exposed in `ctx.headers`.
- Node-native TLS certificate rotation uses `setSecureContext`; the native addon
  exposes reload APIs. The Node adapter remains a
  separate, intentionally narrower surface and does not automatically gain new
  Rust-server features.
- Node routes export contract manifests explicitly; client generation remains in
  `rustify-client-gen`. The Node e2e test runs generated TypeScript clients
  against the Node contract fixture using the shared Rust/Node manifest fixture.
- Validator-specific issue codes and formats are normalized to `missing`,
  `duplicate`, `invalid`, `invalid_value`, `invalid_encoding`, `invalid_json`,
  or `invalid_body`, with messages and pointers preserved.
- The experimental N-API bridge under `crates/rustify-node` is not a supported
  shipping surface. The fresh 0.5 native-engine spike lives in
  `crates/rustify-node-native`; it is an opt-in prototype, not a shipped or
  prebuilt package. Its pinned `/json` gate missed the Node-native and Fastify
  baselines; [ADR 0036](adr/0036-node-adapter-native-transport-exception.md)
  keeps the native transport as an optional preview. Native HTTP/3 options are
  wired to the engine listener, but Node-side HTTP/3 client
  coverage is still pending. Native TLS supports SNI/wildcards, mTLS, OCSP
  response attachment with verified stapling, and certificate reload; the Node
  adapter provides an HTTP-01 `AcmeProvisioner` with an install callback for
  both Node-native and native TLS contexts.
- TLS/HTTP2 performance gates are pre-registered. A pinned shared-host
  diagnostic is recorded at
  [2026-12-26-node-tls-http2-shared-host-diagnostic.md](../benchmarks/results/2026-12-26-node-tls-http2-shared-host-diagnostic.md);
  no dedicated-host result or parity claim has been recorded.
- The Node adapter does not expose an HTTP/3/QUIC transport.

## Generated TypeScript client

- The generator consumes manifest versions 1 through 5. Version 2 adds
  generated header/cookie inputs, local constraint checks, and doc comments;
  version 3 adds multipart file fields and requires Blob-capable form handling;
  version 4 adds SSE/NDJSON/raw-byte response streaming; version 5 adds
  WebSocket clients and typed NDJSON request streaming. Older versions are
  retained for compatibility.
- No generated operations for raw routes, HEAD, or OPTIONS.
- Generated WebSocket clients require a platform `WebSocket` or
  `ClientOptions.webSocket` factory, exchange JSON text messages only, and
  require a custom factory for custom handshake headers or cookies in browsers.
- No schema references or recursive types; schemas are inlined.
- No runtime validation of response bodies.
- No incremental generation or watch mode.
- Route-group tags are inherited into manifest v2 route tags; route-group
  prefixes and middleware behavior are not part of the generated client
  contract.
- Any HTTPS, HTTP/2, or HTTP/3 behavior comes from the JavaScript runtime's
  `fetch` implementation, not a Rustify-specific client transport layer.
