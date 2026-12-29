# ADR 0011: TLS and HTTP/2 implementation foundations

- Status: Accepted
- Date: 2026-12-26
- Related: [ADR 0001](0001-engine-boundary.md),
  [ADR 0004](0004-performance-fallbacks.md),
  [M6 TLS/HTTP2 plan](../m6-tls-http2-plan.md)

## Context

ADR 0001 kept TLS and HTTP/2 outside the initial engine while leaving the
connection layer generic over Tokio byte streams. M6 adds native TLS and
HTTP/2 for the Rust server. The milestone plan and review fixed the scope:

- Rust server only; the Node adapter and generated TypeScript client do not
  change and their package versions stay unchanged.
- TLS is feature-gated and single-certificate by default; TLS 1.2 and 1.3 are
  supported; mTLS, SNI routing, and hot reload are not convenience features.
- HTTP/2 is feature-gated and disabled by default; HTTP/1.1 remains the
  default API and behavior.
- Prior-knowledge h2c is included; HTTP/1.1 `Upgrade: h2c` is excluded.
- HTTP/2 concurrency and memory limits favor safety first and stay
  configurable so later tuning does not require an API change.
- TLS/HTTP2 performance is a separate pre-registered measurement track.

Two different implementation problems are involved. TLS is a cryptographic
protocol whose implementation should not be written for this project. HTTP/2
adds HPACK, frame state, flow control, and connection/stream error machinery;
implementing that state machine in-house would reproduce a large security-
critical surface without a performance requirement that justifies it.

## Decision

### 1. TLS foundation

Use **`rustls` + `tokio-rustls`** for TLS. The initial dependency uses rustls's
default feature set and crypto provider:

- **AWS-LC-RS** is the crypto provider for Keldstone's TLS path.
- TLS 1.2 and TLS 1.3 are supported; TLS 1.0 and 1.1 are not configured.
- No custom cipher-suite policy is introduced in M6. Rustls's safe defaults
  are used.
- TLS 1.3's default rustls configuration is used. Early data (0-RTT) is not
  enabled by Keldstone.
- The convenience API supports one certificate chain and key. An advanced
  constructor taking an already-built `rustls::ServerConfig` is the escape
  hatch for SNI/mTLS policy; those policies are the caller's responsibility.
- Certificate and key material is loaded before accepting connections.
  Private-key contents are never logged or included in error messages.
- Dynamic certificate reload, SNI routing, mTLS, and OCSP stapling are not
  convenience features in M6.

`rcgen` is a test-only dependency and uses the same AWS-LC-RS provider to
generate short-lived test certificates.

### 2. HTTP/2 foundation

Use the **`h2` crate** for HTTP/2 framing, HPACK, stream state, and flow
control. Keldstone owns:

- listener ownership and connection admission;
- TLS and protocol selection;
- per-stream dispatch into the existing `Service` seam;
- semantic request/response translation;
- concurrency, body-buffer, header, and timeout enforcement;
- response backpressure and error/reset mapping; and
- graceful shutdown via GOAWAY and the existing shutdown grace period.

An in-house HTTP/2 state machine is not part of M6. If the `h2` integration
proves unsuitable, the fallback decision follows ADR 0004 rather than starting
an unbounded protocol rewrite.

### 3. Protocol selection and cleartext HTTP/2

- TLS with both protocols configured offers ALPN `h2` then `http/1.1` and
  selects HTTP/2 when the peer offers it. A client with no ALPN uses
  HTTP/1.1. A client offering only unsupported protocols fails the handshake
  rather than being silently downgraded. M6.1 initially qualifies TLS with
  HTTP/1.1 only; M6.2 adds the h2 ALPN path.
- TLS without HTTP/2 serves HTTP/1.1 over TLS through the existing H1 engine
  with `Scheme::Https`.
- h2c is available only as an explicitly configured prior-knowledge listener.
  The HTTP/1.1 `Upgrade: h2c` mechanism is not supported.
- There is no automatic protocol sniffing on a cleartext listener.
- HTTP/2 over TLS uses `Version::Http2` and `Scheme::Https`; h2c uses
  `Version::Http2` and `Scheme::Http`.

### 4. Scope and exclusions

M6 covers the Rust server's native TLS and HTTP/2 support. The following are
outside this milestone:

- HTTP/3 and QUIC.
- HTTP/2 server push and priority scheduling.
- CONNECT and extended CONNECT, WebSockets, and protocol upgrades.
- Application-visible request and response trailers. Request trailers are
  drained and discarded unless a later milestone exposes them.
- Request-body streaming and multipart handling; request bodies remain
  buffered.
- Node adapter TLS/HTTP2 and Node package changes. The generated TypeScript
  client already uses `fetch` and is unchanged. The Node TLS/HTTP2 follow-up
  outside M6 is recorded in [ADR 0013](0013-node-adapter-tls-http2.md).
- A TLS/HTTP2 parity or throughput claim. That requires a new pre-registered
  protocol.

`Expect: 100-continue` remains the supported expectation behavior, matching
the HTTP/1.1 engine; other expectations are rejected. 101 Switching Protocols
is not supported.

### 5. Feature and compatibility policy

- Add optional `tls` and `http2` Cargo features to `keldstone-http`; forward them
  from `keldstone`. Both features are off by default and the default feature set
  keeps the HTTP/1.1 API, behavior, and allocation budgets unchanged.
- `Version::Http2` is compiled only when `http2` is enabled. This is an
  explicitly accepted opt-in compatibility exception: downstream users who
  enable `http2` and exhaustively match `Version` must add a wildcard. A
  future major release can make the enum non-exhaustive for further protocol
  versions.
- No Rust major release is proposed for M6. No Node or TypeScript package
  version or API compatibility change is part of M6.
- The API, safety limits, and timeout mapping are recorded in
  [ADR 0012](0012-m6-transport-api-and-limits.md).

## Consequences

- M6 introduces rustls, tokio-rustls, h2, and their transitive build
  dependencies. AWS-LC-RS adds a native build dependency; CI and release builds
  must validate it on supported Linux toolchains.
- HTTP/2 framing and HPACK correctness largely come from `h2`, while Keldstone
  owns the application-level security and memory limits around it.
- The H1 cleartext engine remains the default and is not rewritten to share
  HTTP/2 connection machinery.
- HTTP/2 stream multiplexing requires a new concurrency and memory model;
  per-stream body buffering can no longer rely on the H1 one-request-per-
  connection assumption.
- TLS termination removes the assumption that first-release deployments are
  always behind a TLS-terminating proxy, but it does not make the Node adapter
  TLS-capable.
- No performance parity claim follows from this ADR.

## M6.0 spike evidence

The M6.0 spike is a test-only module in
`crates/keldstone-http/src/transport_spike.rs` (compiled only for tests with
`tls` and `http2`). It validates:

- TLS HTTP/1.1 through the existing `serve_connection` path with
  `Scheme::Https` and ALPN `http/1.1`;
- TLS HTTP/2 with ALPN `h2`, `h2::server::handshake`, headers, method, URI,
  authority, typed service dispatch, and a framed response;
- `Version::Http2` spelling "HTTP/2"; and
- the existing service seam without changing H1 parser/writer behavior.

The spike deliberately does not implement the public transport API, HTTP/2
request bodies, streaming response mapping, per-stream deadlines, global
stream limits, h2c, or connection shutdown. Those are M6.1/M6.2 work.

The spike module was removed in M6.2 after the production HTTP/2 loop and its
tests landed. Run the equivalent production coverage with:

```sh
cargo test -p keldstone-http --features tls,http2
```
