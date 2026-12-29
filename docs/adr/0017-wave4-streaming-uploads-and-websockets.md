# ADR 0017: Wave 4 streaming I/O, uploads, and WebSockets

- Status: Accepted
- Date: 2026-12-26
- Scope: Post-M6 Wave 4
- Related: [ADR 0015](0015-wave2-production-web-essentials.md), [ADR 0016](0016-wave3-openapi-metrics-and-docs.md), [ADR 0006](0006-peer-disconnect.md)

## Context

The first release deliberately buffered request bodies and did not support
protocol upgrades. Wave 4 adds opt-in streamed request bodies, bounded
multipart uploads, streaming compression, HTTP/1.1 WebSocket upgrades, and
cooperative cancellation while preserving the default buffered request path
and the existing allocation/protocol gates.

## Decisions

### Streaming request bodies

Streaming is a server-mode opt-in:

```rust
let config = ServerConfig::default().with_streaming_request_bodies();
```

When enabled, the engine delivers Content-Length and chunked request bodies to
the service through an owned `RequestBody` handle instead of first buffering
them. The handle is cloneable, exposes `next_chunk()` and `read_to_end()`, and
is fed through a bounded eight-chunk channel so a slow handler applies
backpressure to the peer. The engine's existing body limits and body-read
deadline still apply. The HTTP/2 pump releases flow-control capacity only
after a chunk is accepted by the channel.

`Request::body_stream()` exposes the handle. The framework auto-buffers
requests for non-streaming routes so typed JSON handlers and ordinary raw
handlers continue to work in streaming server mode. A raw route opts into
streaming with `.stream_request_body()`; its `RawRequest` contains a cloned
`body_stream` handle and an empty buffered `body`. Streaming routes should not
be wrapped by body-consuming typed middleware, because request bodies are
delivered raw rather than parsed for those middleware inputs.

HTTP/1.1 streaming uses the same chunked decoder as buffered requests, with
decoded accounting separated from the scratch buffer so partial chunks can be
delivered incrementally. If a handler returns before consuming a body, the
connection is closed rather than reused. Engine body errors map to
`RequestBodyError` and, for auto-buffered framework routes, to 413/408/400
Problem Details responses.

### Multipart uploads

The `multipart` feature uses `multer 3.1` for multipart framing and adds a
bounded spooling layer:

- `MultipartLimits` controls total bytes, per-part bytes, non-file field bytes,
  part count, and the memory threshold.
- Non-file fields stay in memory within `max_field_bytes`.
- File parts stay in memory up to `memory_threshold`; larger parts are written
  to a temporary file and removed when the `Upload` is dropped.
- `MultipartForm::from_request` prefers a streamed `RawRequest` body and falls
  back to an already-buffered body, so uploads still work when the server is
  not in streaming mode.
- `MultipartError` implements `IntoResponse` and maps limit/parse/IO failures
  to Problem Details (413, 415, 400, 408, or 500).

The server body limit remains an outer hard bound. Applications choosing a
larger multipart limit must also raise the corresponding server limit.

### Streaming compression

`CompressionConfig::streaming(true)` enables gzip framing for streaming
response bodies. Eligible responses get `Content-Encoding: gzip`,
`Vary: Accept-Encoding`, and no `Content-Length` hint; the compressed stream is
produced incrementally and includes the gzip trailer on normal completion.
Streaming compression is disabled by default and skipped for
`text/event-stream`. Buffered compression is unchanged, including the existing
size policy.

### WebSocket upgrades

The `websocket` feature uses `tokio-tungstenite 0.28` for frame protocol
handling; Keldstone validates the HTTP/1.1 handshake itself and uses
`derive_accept_key` for `Sec-WebSocket-Accept`. `websocket::accept` and
`accept_with_config` validate GET, HTTP/1.1, `Connection`/`Upgrade` tokens,
version 13, a valid 16-byte `Sec-WebSocket-Key`, and an empty request body. They
return a `101 Switching Protocols` response with an upgrade handler.

The engine response type can carry a `Upgrade` handler. HTTP/1.1 writes the
`101` head only when such a handler is attached, forwards the application's
`Connection`/`Upgrade` headers, then hands the connection to a bounded duplex
bridge (64 KiB) that drives the protocol handler with backpressure. This keeps
the connection task's borrowed stream and TLS transport ownership intact.
HTTP/2 extended CONNECT is not implemented; `accept` rejects non-HTTP/1.1
requests. Subprotocol selection and WebSocket extension negotiation are not
exposed in this wave.

WebSocket handlers run after the switching response and are application-owned
streams. Default Tungstenite frame/message limits apply unless
`accept_with_config` supplies a `WebSocketConfig`.

### Cooperative cancellation

`App::with_cancellation()` enables a cloneable `CancellationToken` per request
in extensions. It is opt-in so the default typed path does not pay for an
allocation. When enabled, the application cancels the token when the handler
timeout expires or the handler panics. Streaming response bodies are wrapped
so that dropping the response stream cancels the same token, which lets
background work observe client disconnect or stream completion cooperatively.
Handlers and upgrades can capture the token from extensions and select on
`cancelled()`.

This is cooperative: it does not make peer FIN an automatic handler abort
(ADR 0006 remains applicable while a handler is running), and server shutdown
continues to use the existing graceful-drain/abort behavior.

## Consequences

- The default server still buffers request bodies and uses buffered
  compression; no default path allocation or protocol behavior changes.
- Streaming request bodies require both server configuration and an explicit
  streaming raw route intent. Typed bodies remain JSON-buffered.
- Multipart files are bounded in memory and disk by configured limits; no
  virus scanning, filename sanitization policy, or resumable upload protocol is
  provided.
- WebSockets are supported over HTTP/1.1 and TLS; HTTP/2 extended CONNECT,
  subprotocol negotiation, and WebSocket extensions remain later work.
- Streaming compression is gzip-only and disabled by default; no Brotli/Zstd
  streaming support is added.
- No new throughput or performance-parity claim is published. Existing H1
  allocation and H1/H2 conformance gates remain mandatory.
