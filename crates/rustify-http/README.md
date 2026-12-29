# rustify-http

The HTTP engine underneath Rustify. It owns the in-house HTTP/1.1 parser,
connection lifecycle, response writer, resource limits, and the optional TLS,
HTTP/2, HTTP/3, Unix-domain, and socket-activation transports.

This is a low-level engine crate. Applications normally use the `rustify`
facade for routing, handlers, middleware, and server lifecycle. Depend on
`rustify-http` directly only when building an adapter or embedding the engine.
The engine API is stable for Rust v1 and is the seam used by the fallback
policy in the transport design record.

## Cargo features

`rustify-http` has no default features.

| Feature | Adds |
| --- | --- |
| `tls` | rustls TLS transport, `TlsConfig`, and `CertificateReloader`. |
| `http2` | HTTP/2 over TLS and prior-knowledge h2c, plus `Http2Config`. |
| `http3` | HTTP/3 over QUIC; implies `tls` and `http2`. |
| `uds` | Unix-domain stream listeners (plain, TLS, and HTTP/2; not HTTP/3). |
| `systemd` | Inherited systemd TCP/Unix listeners through `listenfd`; implies `uds`. |
| `in-process` | Owned, buffered synthetic requests without a socket or wire parse. |
| `testing` | Test request-builder aliases; implies `in-process`. |
| `fuzz` | Internal fuzz-target entry points; not for production use. |

The facade forwards the transport, listener, in-process, and testing features
(not the internal `fuzz` feature):

```toml
rustify = { package = "rustify-framework", version = "1.0.0", features = ["tls", "http2"] }
# or, when embedding the engine directly:
rustify-http = { version = "1.0.0", features = ["tls", "http2"] }
```

## Key API

- **Entry points:** `serve` and `serve_transport` accept a bound listener, a
  `Service` implementation, a `ServerConfig`, and a shutdown receiver.
  `Service::call` is the raw dispatch seam; it returns an owned `Response`
  from a borrowed `Request`.
- **Configuration:** `ServerConfig` (`limits`, `timeouts`,
  `stream_request_bodies`), `Limits`, `Timeouts`, and `TransportConfig`.
  `ServerConfig::with_streaming_request_bodies` opts into explicit streaming
  request bodies.
- **Semantic types:** `Request`, `RequestHead`, `RequestBody`, `RequestHeaders`,
  `Response`, `ResponseBody`, `ResponseHeaders`, `ResponseStream`, `Bytes`,
  `Scheme`, `Version`, and `ProtocolError`.
- **Transports and upgrades:** `TransportConfig`, `TlsConfig`,
  `CertificateReloader`, `Http2Config`, `Http3Config`, `Upgrade`, and
  `UpgradedIo`/`UpgradedStream`.
- **Additional surfaces:** `in_process` and `testing` request builders, `uds`
  listener helpers, and `systemd` listener activation.

```rust
use rustify_http::{Limits, ServerConfig};

let config = ServerConfig {
    limits: Limits {
        max_body_bytes: 2 * 1024 * 1024,
        ..Limits::default()
    },
    ..ServerConfig::default()
};
```

The defaults are deliberate rejection boundaries: an 8 KiB request line,
32 KiB of headers, 100 header fields, a 1 MiB buffered body, and 10,000
concurrent connections. Limits change which status code the engine can send;
they never truncate silently.

## Guarantees and limits

- HTTP/1.1 is the default transport. TLS, HTTP/2, h2c, and HTTP/3 are all
  feature-gated. HTTP/3 serves QUIC on UDP on the same port as the TCP
  listener and requires TLS 1.3.
- The HTTP/3 surface excludes WebTransport, extended CONNECT, 0-RTT, server
  push, and trailer visibility.
- Unix-domain listeners share the stream engine, so TLS and HTTP/2 work, but
  HTTP/3 is rejected because it needs UDP. Unix peers have no IP address and
  report no peer address.
- `systemd` activation requires the `uds` feature for the shared listener
  machinery. `testing` and `fuzz` are development features, not deployment
  features.
- Timeouts are explicit budgets; a zero duration is an immediately expired
  deadline, not "disabled". Shutdown stops accepting, signals connections to
  close, and allows in-flight responses to finish up to the configured grace
  period.
- A `CertificateReloader` update affects new TLS handshakes; established
  connections keep their existing certificate.
- The engine knows nothing about routing, middleware, sessions, JSON helpers,
  or response compression. Those are facade concerns.

## Documentation

- [Rust framework guide](../../docs/framework.md) — transports, limits, and
  lifecycle.
- [Limitations and non-goals](../../docs/limitations.md) — protocol and
  framework boundaries.
- [Batteries and feature reference](../../docs/batteries.md) — feature map.
- [HTTP/1.1 requirements](../../docs/http11-requirements.md) and
  [HTTP/2 requirements](../../docs/http2-requirements.md).
- [Performance fallback policy](../../docs/adr/0004-performance-fallbacks.md)
  for the engine boundary.
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`rustify`](../rustify) — public facade, routing, middleware, and server
  lifecycle.
- [`rustify-core`](../rustify-core) — router, input contracts, and problem
  details.
- [`rustify-acme`](../rustify-acme) — HTTP-01 certificate provisioning that
  installs into `CertificateReloader`.
