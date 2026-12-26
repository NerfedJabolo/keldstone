# Limitations and non-goals

This page records the known limitations of the M6 Rustify release and the Node
adapter TLS/HTTP2 follow-up. The [M6 plan](m6-tls-http2-plan.md),
[framework guide](framework.md), [Node adapter guide](node-adapter.md), and
[HTTP/2 requirements](http2-requirements.md) remain the detailed references.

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
- Server push, priority scheduling, CONNECT and extended CONNECT, WebSockets,
  protocol upgrades, request-body streaming, multipart handling, and
  application-visible request or response trailers are outside the M6 HTTP/2
  surface. Request trailers are drained and discarded.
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

- No route groups or user-defined application-wide middleware yet; built-in
  app layers are configured with `App::with_*`, and typed layers are
  per-route.
- No typed header extractors; use raw request capture or a raw route.
- Input constraints cover numeric `min`/`max` and `String`/`Vec` length only;
  pattern, format, and enum constraints are not expressed in contracts.
  Body constraints are not expressed in contract attributes.
- Scalar constraints are not encoded in manifest version 1 or enforced by the
  generated TypeScript client; the Rust server still enforces them.
- No wire-name renaming for input fields.
- Raw route handlers receive owned request snapshots rather than a borrowed
  zero-copy view.
- Request bodies are fully buffered. Built-in compression applies only to
  complete buffered responses.
- Peer-FIN cancellation of an already-running handler is not implemented; the
  handler timeout remains the primary cancellation mechanism.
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
- No route groups or app-wide middleware contract metadata yet.
- Any HTTPS or HTTP/2 behavior comes from the JavaScript runtime's `fetch`
  implementation, not a Rustify-specific client transport layer.
