# ADR 0024: WebSockets over HTTP/2

- Status: Accepted
- Date: 2026-12-26
- Scope: RFC 8441 extended CONNECT WebSocket transport
- Related: [ADR 0011](0011-tls-http2-foundations.md) (TLS/HTTP/2 foundations), [ADR 0023](0023-private-cookies.md)

## Context

Keldstone supported WebSocket upgrades over HTTP/1.1/TLS and optional
`permessage-deflate`, while its HTTP/2 transport rejected every CONNECT. Axum
and other Rust frameworks support RFC 8441 WebSockets over HTTP/2, and the
underlying h2 crate exposes both the extended-CONNECT setting and the per-stream
send/receive halves needed to bridge WebSocket bytes.

## Decisions

- Add the opt-in `websocket-http2` feature (included in `batteries`) and enable
  the h2 server extended-CONNECT setting.
- Expose the `:protocol` extension on `Request`/`RawRequest`; permit CONNECT
  only when an extended protocol is present, and continue rejecting plain
  CONNECT with 501.
- Add `App::connect` and `Group::connect` route helpers. An endpoint that also
  serves HTTP/1.1 registers both GET and CONNECT explicitly.
- Build an HTTP/2 tunnel adapter (`AsyncRead`/`AsyncWrite` over h2 stream halves)
  with flow-control backpressure and close/reset handling, then reuse the
  existing `Upgrade` plumbing and WebSocket handlers.
- WebSocket accept helpers detect HTTP/2 extended CONNECT and return 200, omit
  `Upgrade`/`Connection`, skip `Sec-WebSocket-Key`, and preserve subprotocol and
  `permessage-deflate` negotiation. H1 behavior remains 101.
- Reject invalid extended CONNECT responses (non-200 upgrade or non-empty body)
  with a safe 500 rather than emitting an illegal HTTP/2 handshake.

## Consequences

- WebSocket endpoints can run over h2c and TLS HTTP/2 without an H1 fallback.
- The h2 stream stays inside the existing server task, so shutdown/drain
  accounting remains consistent.
- HTTP/3 WebSockets (RFC 9220), WebTransport, and arbitrary extended CONNECT
  protocols are outside this decision.
