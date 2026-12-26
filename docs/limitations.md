# Limitations and non-goals

This page records the known limitations of the M6 Rustify release, the Node
adapter TLS/HTTP2 follow-up, and post-M6 Waves 1–5. The [M6 plan](m6-tls-http2-plan.md),
[framework guide](framework.md), [Node adapter guide](node-adapter.md), and
[HTTP/2 requirements](http2-requirements.md), plus
[ADR 0014](adr/0014-wave1-routing-middleware-and-inputs.md) and
[ADR 0015](adr/0015-wave2-production-web-essentials.md) and
[ADR 0016](adr/0016-wave3-openapi-metrics-and-docs.md) and
[ADR 0017](adr/0017-wave4-streaming-uploads-and-websockets.md) and
[ADR 0018](adr/0018-wave5-batteries-cli-and-integrations.md), remain the
detailed references.

## Transport and protocol

- HTTP/1.1 cleartext remains the default. Native TLS and HTTP/2 are opt-in
  cargo features (`tls`, `http2`).
- The TLS convenience API supports one certificate chain and key, TLS 1.2 and
  1.3, and no client authentication. SNI routing, certificate reload, and
  mTLS policy require the `TlsConfig::from_rustls` escape hatch. TLS 1.0/1.1,
  0-RTT, and OCSP convenience configuration are not provided.
- HTTP/2 is available over TLS with ALPN `h2`/`http/1.1` fallback, or as a
  prior-knowledge h2c listener. There is no protocol sniffing and no HTTP/1.1
  `Upgrade: h2c`.
- Server push, priority scheduling, CONNECT and extended CONNECT, HTTP/2
  WebSockets, and application-visible request or response trailers are outside
  the M6 HTTP/2 surface. Request trailers are drained and discarded. HTTP/1.1
  WebSocket upgrades and opt-in streaming request bodies are Wave 4 features;
  opt-in request-body streaming also works on HTTP/2.
- A per-stream `header_read` timeout has no direct h2 equivalent. M6 accepts
  the slow-HEADERS gap with header-list, stream, connection, idle, and
  handshake limits; see [the accepted limitation](http2-requirements.md#accepted-limitation-slow-headers).
- Peer `RST_STREAM` stops response delivery, but cancellation of an
  already-running handler remains deferred to the existing framework timeout
  behavior.
- HTTP/3/QUIC is not implemented.
- TLS/HTTP2 performance parity is not measured or claimed. The M6.4 baselines
  and dedicated-host gate protocol are in place, but the gate has not been
  executed and no optimization/fallback pass is authorized.

## Rust framework

- Group middleware applies only to routes registered after the layer call and
  not to automatic OPTIONS, 404, or 405 responses; app-level middleware covers
  those cases.
- Input constraints cover numeric `min`/`max`, `String`/`Vec` length, and `in`
  allow-lists by default. `pattern`/`format` (email, UUID, IP) and nested
  `garde` body validation require the `validation` feature.
- Scalar constraints are not encoded in manifest version 1 or enforced by the
  generated TypeScript client; the Rust server still enforces them. Header
  and cookie fields are not emitted in manifest version 1.
- Raw route handlers receive owned request snapshots rather than a borrowed
  zero-copy view.
- Request bodies are buffered by default. Streaming request bodies require
  `ServerConfig` opt-in and an explicit streaming raw route; typed/JSON bodies
  remain buffered. WebSockets are HTTP/1.1/TLS only (no HTTP/2 extended
  CONNECT, subprotocol selection, or extension negotiation), and streamed
  multipart files are bounded memory/temp-file spooling.
- Streaming compression is gzip-only, opt-in, and skipped for SSE; buffered
  compression policy is unchanged.
- Static files support single byte ranges; multiple ranges are served in full,
  `If-Range` is not implemented, and directory listings are not provided.
  Precompressed siblings are assumed to be valid `.br`/`.gz` content.
- Sessions use an absolute TTL without sliding expiration or key rotation;
  `MemorySessionStore` is in-process and bounded by entry count. CSRF is
  header-only and session-backed.
- Trusted-proxy handling uses exact peer IPs and `X-Forwarded-For`/
  `X-Forwarded-Proto`, not RFC `Forwarded` or CIDR policy lists. Rate limiting
  is a fixed-window in-memory limiter.
- SSE does not implement replay from `Last-Event-ID`.
- `TestClient`/`TestServer` require the optional `testing` feature.
- OpenAPI export covers schema-bearing typed routes; raw routes, raw/text
  responses, and HEAD/OPTIONS routes are excluded. It does not infer security
  schemes from auth extractors, and the built-in docs page is a compact
  self-contained viewer rather than a full Swagger UI/Redoc replacement.
- Manifest v2 is additive; the current Node/TypeScript client packages still
  consume manifest v1 and do not yet generate from v2 constraints/header/cookie
  metadata.
- Metrics are route-template Prometheus metrics held in-process; they are not a
  multi-process aggregation store. Health checks are synchronous. OpenTelemetry
  metrics require the application to configure a global meter provider; no SDK
  or exporter is bundled.
- `batteries` is an opt-in meta-feature and pulls the complete web dependency
  surface. The CLI `dev` command runs `cargo run` and is not a watcher.
- `rustify routes`/`openapi`/`client` rely on an explicit file or the starter
  `src/bin/export.rs` convention. Client generation requires Node.js and the
  `rustify-client` CLI; the generated client still consumes manifest v1.
- `rustify-sqlx` is a thin pool wrapper; drivers, migrations, and transaction
  policy remain application-owned. `rustify-templates` is a thin response
  layer; template loading/reloading and asset pipelines remain application or
  reverse-proxy concerns.
- Peer-FIN cancellation of an already-running handler is not implemented;
  when cooperative cancellation is enabled, handler timeout/panic and streaming
  response drop cancel the request `CancellationToken`.
- The generated client surface covers schema-bearing non-HEAD/OPTIONS routes;
  see the [client guide](client.md) for the supported schema subset.

## Node adapter

- Request and response bodies are buffered; streaming is deferred.
- The HTTP stack is Node's. Rust-engine-specific header limits, timeout phases,
  parser error codes, and HTTP/1.0 edge behavior do not carry over.
- TLS and HTTP/2 use Node's built-in servers and OpenSSL/HTTP/2 stack.
  Cleartext HTTP/2 is prior-knowledge h2c only; secure HTTP/2 enables HTTP/1.1
  ALPN fallback. HTTP/2 pseudo-headers are not exposed in `ctx.headers`.
- TLS certificate rotation requires restarting the listener; no reload policy
  is added beyond the supplied Node TLS options.
- Routes are not generated into TypeScript clients from the adapter; the
  generated client is a separate Rust-manifest surface.
- Validator-specific issue codes and formats are normalized to `invalid`, with
  messages and pointers preserved.
- The experimental N-API bridge under `crates/rustify-node` is not a supported
  shipping surface.
- TLS/HTTP2 performance gates are pre-registered, but no dedicated-host result
  or parity claim has been recorded.

## Generated TypeScript client

- No generated operations for raw routes, HEAD, or OPTIONS.
- No schema references or recursive types; schemas are inlined.
- No runtime validation of response bodies.
- No incremental generation or watch mode.
- Route-group and app-middleware metadata is not part of the generated client
  contract; group prefixes appear only in the manifest route paths.
- Any HTTPS or HTTP/2 behavior comes from the JavaScript runtime's `fetch`
  implementation, not a Rustify-specific client transport layer.
