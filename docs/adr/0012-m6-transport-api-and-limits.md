# ADR 0012: M6 transport API, limits, and compatibility

- Status: Accepted
- Date: 2026-12-26
- Related: [ADR 0011](0011-tls-http2-foundations.md),
  [M6 TLS/HTTP2 plan](../m6-tls-http2-plan.md)

## Context

M6 adds TLS and HTTP/2 to a framework that already exposes:

- `App::bind(addr, ServerConfig)` and `Server::bind` for plain HTTP/1.1;
- the lower-level `rustify_http::serve(listener, service, config, shutdown)`;
- public `ServerConfig` fields for limits and timeouts; and
- public semantic request/response types shared by the engine and framework.

The new transport must remain additive for default-feature users, keep the
Node and TypeScript packages unchanged, and be safe with HTTP/2's multiplexed
concurrency. The M6.0 rustls+h2 spike validated the request/response seam but
did not add a public transport API.

## Decision

### Public API surface

The following names are settled for M6.1/M6.2. They are feature-gated except
for the transport pairing type itself:

- `TransportConfig` — additive transport configuration. It is available
  without TLS/HTTP2 features and represents plain HTTP/1.1 by default.
- `TlsConfig` — available with the `tls` feature.
- `Http2Config` — available with the `http2` feature.
- `App::bind_transport(addr, ServerConfig, TransportConfig)` — additive
  framework entry point. Existing `App::bind` stays unchanged and means plain
  HTTP/1.1.
- `Server::bind_transport(addr, App, ServerConfig, TransportConfig)` — the
  corresponding `Server` constructor.
- `rustify_http::serve_transport(listener, service, config, transport,
  shutdown)` — the lower-level equivalent of `serve` for transport-aware
  callers.
- `TransportConfig::new()`/`Default` means plain HTTP/1.1.
- `TransportConfig::tls(TlsConfig)` enables TLS and is compiled only with
  `tls`.
- `TransportConfig::http2(Http2Config)` enables HTTP/2. With TLS it negotiates
  ALPN; without TLS it creates a prior-knowledge h2c listener.
- `TransportConfig::handshake_timeout(Duration)` sets the TLS/h2-preface
  handshake deadline, defaulting to 10 seconds. It is compiled with the
  transport features that can use it; M6.1 exposes it with `tls`.
- `TlsConfig::from_pem_files(...)`, `TlsConfig::from_pem(...)`, and
  `TlsConfig::from_rustls(Arc<rustls::ServerConfig>)` are the initial TLS
  constructors. The conventional path is one certificate chain and key; the
  rustls constructor is the escape hatch for SNI/mTLS policy.
- `Http2Config::new()`/`Default` and its initial builder methods are
  `max_concurrent_streams` and `max_in_flight_requests`. Both settings are
  validated before binding.

M6.1 implements the TLS portion of this surface. The `Http2Config` type,
`TransportConfig::http2`, and HTTP/2 protocol dispatch are added in M6.2.

The transport owns ALPN. When TLS and HTTP/2 transport are both configured
(M6.2), it offers `h2` then `http/1.1`; an `Arc<rustls::ServerConfig>`
supplied through `from_rustls` is normalized to that enabled protocol set when
bound. M6.1's TLS transport advertises only `http/1.1`. A missing ALPN
selection dispatches to HTTP/1.1 when that protocol is enabled; an unsupported
selection fails the handshake.

`ServerConfig` gains no new fields. Existing HTTP/1.1 limits and timeouts keep
their meanings and defaults. There is no public API change to the Node
adapter or TypeScript client.

### Default concurrency and memory limits

The initial safety-first defaults are:

| Setting | Default | Notes |
|---|---:|---|
| HTTP/2 concurrent streams per connection | 32 | Advertised as `SETTINGS_MAX_CONCURRENT_STREAMS`; configurable upward. |
| HTTP/2 in-flight requests per bound server | 256 | Shared semaphore across that server's HTTP/2 connections; configurable. |
| Request body limit | 1 MiB | Existing `ServerConfig.limits.max_body_bytes`. |
| HTTP/2 header-list limit | Derived from existing header limits | The h2 `max_header_list_size` is derived from `Limits.max_header_bytes`; `max_header_count` is checked before dispatch. |
| HTTP/2 frame/window/send-buffer settings | h2 defaults | May become configurable after measurement; no current public knob. |

When the global in-flight limit is exhausted, a newly accepted HTTP/2 stream
must not buffer its body or run a handler. It is reset with `REFUSED_STREAM`
(retryable) as soon as possible. The per-connection limit is enforced by the
advertised h2 setting. With the defaults, concurrent buffered request bodies
are bounded by 256 × 1 MiB; headers and h2 frame state add a smaller bounded
amount per stream and connection. The exact ceiling is part of the HTTP/2
security tests.

HTTP/1.1 limits for request lines, chunk lines, raw chunked wire bytes, and
chunk trailers do not have direct HTTP/2 counterparts. HTTP/2 uses its own
header/frame limits and the decoded request-body limit; those H1-only fields
are documented as not applicable to HTTP/2 rather than silently reinterpreted.

### Timeout and close mapping

| Setting/phase | HTTP/1.1 over TLS | HTTP/2 |
|---|---|---|
| `TransportConfig::handshake_timeout` (default 10 s) | TLS handshake; close on expiry | TLS handshake and h2 connection preface; close on expiry |
| `Timeouts.header_read` (10 s) | Existing H1 head deadline | No direct per-stream equivalent: h2 parses a complete header block before yielding the stream. The handshake deadline covers connection setup; h2 header-list and stream/connection limits bound header memory. A slow-HEADERS timeout is a known M6.2 security review item. |
| `Timeouts.body_read` (30 s) | Existing H1 body deadline | Per-stream deadline from stream acceptance to `END_STREAM`; on expiry the stream is failed (a 408 response where still possible, otherwise a stream reset) without terminating unrelated streams. |
| `Timeouts.write` (10 s) | Existing per-write H1 deadline | Per-stream response-capacity/write wait; expiry resets the affected stream. h2's send-buffer limit bounds queued response data. |
| `Timeouts.keep_alive_idle` (30 s) | Existing idle-request deadline | Connection-level idle deadline when there are no active streams; close after the deadline (GOAWAY where possible). Server-initiated PINGs are not planned for M6. |
| `Timeouts.close_drain` (250 ms) | Existing H1 close-drain behavior | Not applicable; HTTP/2 uses GOAWAY and graceful stream completion. |
| `Timeouts.shutdown_grace` (10 s) | Existing H1 drain deadline | GOAWAY, then drain active streams until the same grace deadline; abort/close remaining streams after it. |

HTTP/2 does not gain a new independent keep-alive policy in M6. All H1
behavior remains unchanged. Any newly discovered HTTP/2-specific timeout gap
must be resolved or explicitly documented before M6.2 exits.

### HTTP/2 request and response semantics

The semantic seam is unchanged:

- h2 method, URI, pseudo-fields, and regular headers become the same `Request`
  head/header/body view used by H1. H2 request headers are copied into an
  owned per-stream buffer; H1's borrowed-wire path stays untouched.
- TLS requests use `Scheme::Https`; h2c requests use `Scheme::Http`. HTTP/2
  requests use the feature-gated `Version::Http2`.
- Request bodies remain buffered up to the configured limit. Request trailers
  are drained and discarded; response trailers are not exposed.
- Response status, fixed/empty bodies, `HEAD`, 204/304, content length, date,
  and response headers follow the same semantic rules. HTTP/2 drops
  connection-specific response fields and rejects status/body combinations
  that cannot be encoded.
- Response streams are supported through h2 send backpressure. A stream error
  resets that stream; it does not make unrelated streams unusable. This
  difference from H1 connection-level stream errors is documented.
- `Expect: 100-continue` matches H1 behavior. Other expectations are rejected.
  101 Switching Protocols, CONNECT/extended CONNECT, push, and upgrades remain
  unsupported.

### Compatibility and release policy

- `tls` and `http2` are optional features, disabled by default in
  `rustify-http` and forwarded by `rustify`.
- The default Rust build keeps its HTTP/1.1 API, limits, timeout behavior, and
  allocation budgets. M6 does not propose a Rust major release.
- Enabling `http2` exposes `Version::Http2`; this is the recorded opt-in
  compatibility exception. A future major can make version enums
  non-exhaustive.
- The Node adapter and generated TypeScript client keep their versions and
  compatibility. M6 does not add Node TLS/HTTP2.

## Consequences

- Transport configuration is additive and keeps `ServerConfig` source
  compatible. Adding future HTTP/2 knobs can use the `Http2Config` builder
  without changing existing fields.
- The per-connection and global defaults deliberately favor a small resource
  footprint over maximum HTTP/2 parallelism; applications can tune them after
  M6 without an API break.
- Per-stream header-read pacing is the main timeout gap inherited from the h2
  crate's API. It must be addressed or explicitly accepted with compensating
  limits before M6.2 completes.
- H2 stream errors become stream-local while H1 retains connection-level
  behavior. Protocol-specific tests and documentation must keep that
  distinction visible.
- Every HTTP/1.1 connection exit now performs a best-effort transport
  shutdown bounded by the write timeout before dropping the stream. For TLS
  this sends `close_notify`; TCP behavior and the H1 close-drain semantics
  remain unchanged.
- No performance claim is made by this ADR.

## M6.0 validation

The spike validated:

- `serve_connection` with a rustls `TlsStream` and `Scheme::Https` for
  HTTP/1.1;
- ALPN `h2`, h2 server handshake, and semantic dispatch through `Service` for
  a GET request with an owned header view;
- a fixed h2 response with content type and a DATA frame containing the
  expected body; and
- the feature-gated `Version::Http2` value and its `"HTTP/2"` spelling.

The spike does not yet validate HTTP/2 request bodies, streaming responses,
the stated timeout/concurrency limits, h2c, GOAWAY shutdown, PING handling, or
the public API names. Those are M6.1/M6.2 work.
