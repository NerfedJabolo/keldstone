# ADR 0013: Node adapter TLS and HTTP/2

- Status: Accepted
- Date: 2026-12-26
- Related: [ADR 0005](0005-node-adapter.md),
  [ADR 0010](0010-node-adapter-node-native-fallback.md),
  [M6 plan](../m6-tls-http2-plan.md)

## Context

The M5 Node adapter is a pure TypeScript package on `node:http`. M6 deliberately
left the Node package unchanged while the Rust server gained native TLS and
HTTP/2. The follow-up outside M6 adds Node TLS and HTTP/2 without reviving the
rejected N-API bridge or introducing a Rust runtime into the Node package.

Node's built-in `node:https` and `node:http2` servers already provide TLS and
HTTP/2 framing on top of Node's event loop. The adapter needs to expose those
transports through the existing route, validation, and response API while
keeping HTTP/1.1 cleartext as the default.

## Decision

1. Extend `ServerOptions` with:
   - `https?: HttpsOptions` — Node HTTPS listener options (key/cert and other
     `node:https`/`node:http2` TLS options); and
   - `http2?: boolean` — enable HTTP/2.
2. Keep the transport mapping explicit:
   - no `https` and `http2` false/absent: `node:http` HTTP/1.1 cleartext;
   - `https` without `http2`: `node:https` HTTP/1.1 over TLS;
   - `https` with `http2: true`: `node:http2.createSecureServer` with ALPN
     `h2` and `allowHTTP1: true` fallback;
   - `http2: true` without `https`: prior-knowledge h2c through
     `node:http2.createServer`.
3. There is no automatic protocol sniffing and no HTTP/1.1 `Upgrade: h2c`.
4. Transport behavior remains Node-owned. The adapter uses the same route
   table, Standard Schema validation, response helpers, deadlines,
   cancellation, and Problem Details shapes across transports. It adds only
   the transport-specific glue:
   - HTTP/2 END_STREAM detection for the bodyless fast path;
   - pseudo-header filtering from the handler-visible `ctx.headers`;
   - HTTP/2-forbidden response-header filtering;
   - the existing handler/context APIs unchanged.
5. `HttpsOptions` is exported as an alias of Node's HTTPS server options. TLS
   certificate reload requires restarting the listener; the adapter does not
   add reload or SNI convenience policy beyond what the supplied Node TLS
   options provide.
6. The package version for this feature release is `0.2.0`. The generated
   TypeScript client is unchanged and remains `1.0.0`; its `fetch`-based
   transport already works with HTTPS and HTTP/2-capable runtimes.
7. TLS and HTTP/2 performance use separate, pre-registered gates in
   [tls-http2-performance-protocol.md](../../benchmarks/tls-http2-performance-protocol.md).
   No parity claim is made until a dedicated-host run is recorded. No
   optimization pass is authorized by that registration.

## Consequences

- TLS/HTTP2 semantics, certificate handling, and HTTP/2 framing come from
  Node's stack rather than the Rust engine. Rust-specific header limits,
  h2spec behavior, and transport timeout phases do not carry over to this
  package.
- The Node adapter remains buffered and single-process; the Rust adapter's
  HTTP/2 limits and Rust framework APIs are not reused by Node.
- Cleartext HTTP/2 in Node is prior-knowledge h2c only. Secure HTTP/2 offers
  HTTP/1.1 ALPN fallback because the adapter enables `allowHTTP1`.
- HTTP/2 pseudo-headers are transport metadata and are not exposed through
  `ctx.headers`; ordinary headers retain the existing lower-case/repeated-field
  behavior.
- Existing HTTP/1.1 cleartext behavior and M5 routes remain the default. Node
  TLS/HTTP2 tests and benchmarks are additive.
- The rejected N-API bridge remains an experimental benchmark artifact; this
  decision does not revive it.

## Verification

- Node adapter tests cover HTTPS HTTP/1.1, secure HTTP/2 with ALPN fallback,
  prior-knowledge h2c, request bodies without `content-length`, pseudo-header
  filtering, response-header filtering, and option validation.
- The new performance baselines are registered but no dedicated-host result
  has been recorded.
