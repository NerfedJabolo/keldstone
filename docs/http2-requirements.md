# HTTP/2 requirements matrix

This document defines the HTTP/2 scope Keldstone satisfies for M6. Rows start
as **Planned**; a row becomes **Covered** only when tests implementing the
requirement exist and pass. **Accepted** rows record a reviewed design gap
with compensating controls; **Deferred** rows record behavior intentionally
outside M6.

Normative references:

- [RFC 9113: HTTP/2](https://www.rfc-editor.org/rfc/rfc9113)
- [RFC 9110: HTTP Semantics](https://www.rfc-editor.org/rfc/rfc9110)
- [RFC 7301: TLS Application-Layer Protocol Negotiation](https://www.rfc-editor.org/rfc/rfc7301)
- [RFC 8446: TLS 1.3](https://www.rfc-editor.org/rfc/rfc8446)
- [RFC 7541: HPACK](https://www.rfc-editor.org/rfc/rfc7541), used by the `h2`
  protocol implementation

The TLS and feature-policy decisions are in
[ADR 0011](adr/0011-tls-http2-foundations.md); the public API, limits, and
timeout mapping are in
[ADR 0012](adr/0012-m6-transport-api-and-limits.md).

## Verification convention

Protocol tests are named with one or more requirement IDs in snake case followed
by a description, for example `h2_conn_001_*`; a combined test lists every ID
it closes, for example `h2_resp_001_002_*`. A requirement is not complete
because it "looks right" or because the upstream `h2` crate claims it; the
named Keldstone tests and the selected `h2spec` sections must pass.

M6.2 verification uses `cargo test --workspace --all-features` and the pinned
h2spec 2.6.0 job in `scripts/h2spec.sh` / CI. The pinned h2spec run covers the
documented scope in strict mode; its server-push test is skipped because
server push is disabled. The M6.0 spike module was removed in M6.2 once the
production engine tests superseded it.

M6.3 adds the `http2_semantics` fuzz target for Keldstone-owned request
conversion, header validation, and response-header sanitization; CI compiles
the fuzz target and the `fuzz,http2` feature combination.

## Scope and deliberate policy

| Topic | Keldstone M6 policy |
|---|---|
| Secure HTTP/2 | HTTP/2 over TLS with ALPN `h2`; TLS 1.2/1.3 through rustls |
| Cleartext HTTP/2 | Prior-knowledge h2c listener mode; no HTTP/1.1 Upgrade |
| Protocol detection | No automatic sniffing on a cleartext listener |
| Server push | Disabled; not exposed by the Keldstone API |
| CONNECT / extended CONNECT | Plain CONNECT rejected; RFC 8441 extended CONNECT WebSockets available with `websocket-http2`; other extended protocols rejected |
| HTTP/1.1 Upgrade | Not supported |
| Request bodies | Buffered by default; opt-in streaming request bodies use bounded flow-controlled pumping |
| Trailers | Buffered request trailers exposed; response trailers emitted after the body |
| Informational responses | `100-continue` matches H1; 101 is unsupported |
| Handler cancellation | Peer RST_STREAM cancels an already-running handler and stops response delivery; local body-limit, body-timeout, and transport failures still reach the handler |
| Node adapter | No HTTP/2 or TLS changes in M6 |

## TLS and protocol selection

| ID | Reference | Requirement | State |
|---|---|---|---|
| H2-TLS-001 | 9113 §3.3; 7301 | TLS listeners offer ALPN `h2` when HTTP/2 is configured; HTTP/1.1 is offered as fallback when both protocols are enabled. | Covered |
| H2-TLS-002 | 9113 §3.3 | A TLS client with no ALPN selection uses HTTP/1.1 when enabled; an unsupported selected protocol fails the handshake. | Covered |
| H2-TLS-003 | 9113 §3.4 | HTTP/2 over TLS reports `Version::Http2` and `Scheme::Https`; h2c reports `Version::Http2` and `Scheme::Http`. | Covered |
| H2-TLS-004 | 9113 §3.4 | h2c is accepted only on an explicitly configured prior-knowledge listener; `Upgrade: h2c` and protocol autodetection are not supported. | Covered |
| H2-TLS-005 | 9113 §3.5; 9110 §7.2 | The request `:scheme` must match the listener scheme; an invalid/missing pseudo-header is rejected rather than routed. | Covered |
| H2-TLS-006 | ADR 0012 | TLS and h2-preface handshakes are bounded by the transport handshake timeout; a timeout closes the connection without an HTTP response. | Covered |

## Connection lifecycle

| ID | Reference | Requirement | State |
|---|---|---|---|
| H2-CONN-001 | 9113 §4.1–4.3 | The HTTP/2 client connection preface and SETTINGS exchange are handled by the `h2` connection; malformed prefaces and frames produce an HTTP/2 connection error and close. | Covered |
| H2-CONN-002 | 9113 §5.1.2; 6.5.2 | Advertise and enforce the configured per-connection concurrent-stream limit; the initial default is 32. | Covered |
| H2-CONN-003 | 9113 §6.5; 6.5.3 | Apply the configured header-list limit to the h2 builder and retain h2 defaults for frame/window/send-buffer settings; do not panic on invalid external settings. | Covered |
| H2-CONN-004 | 9113 §6.7; 6.8 | PING is answered by the h2 implementation; M6 does not add server-initiated keepalive PING policy. | Covered |
| H2-CONN-005 | 9113 §6.8; ADR 0012 | When no streams are active for `keep_alive_idle`, close the connection after the idle deadline; PING does not extend the M6 idle deadline. | Covered |
| H2-CONN-006 | 9113 §5.4 | A connection error closes the affected connection without affecting other connections or the listener. | Covered |
| H2-CONN-007 | 9113 §3.4 | A TLS handshake failure or unsupported ALPN produces no HTTP response and releases the connection permit. | Covered |

## Request pseudo-headers, headers, and targets

| ID | Reference | Requirement | State |
|---|---|---|---|
| H2-REQ-001 | 9113 §8.1–8.1.2 | Required pseudo-headers are present, unique, and valid; pseudo-headers appear only in the header section and are never exposed as ordinary semantic headers. | Covered |
| H2-REQ-002 | 9113 §8.3.1 | Derive semantic authority from `:authority`; a present `Host` field must not contradict it. | Covered |
| H2-REQ-003 | 9113 §8.3.1 | Only origin-form paths and the allowed `OPTIONS *` form reach routing; malformed/unsupported targets are rejected. | Covered |
| H2-REQ-004 | 9113 §8.2; 9110 §5.1 | Request headers remain case-insensitive for lookup, preserve repeated fields, and reject connection-specific fields per HTTP/2 rules. | Covered |
| H2-REQ-005 | 9113 §8.3.1; 8.5; RFC 8441 | Plain CONNECT is rejected; extended CONNECT is accepted only for WebSockets when `websocket-http2` is enabled, with other extended protocols rejected. | Covered |
| H2-REQ-006 | 9113 §8.1.1; 9110 §10.1.1 | Header list and header-count limits bound buffering; over-limit headers fail predictably before application dispatch. | Covered |
| H2-REQ-007 | 9110 §10.1.1 | `Expect: 100-continue` follows H1 behavior; other expectations are rejected with 417 semantics. | Covered |
| H2-REQ-008 | 9113 §8.2 | Response/request header values remain byte-preserving where legal; invalid header content cannot be injected through the semantic API. | Covered |

## Request bodies and trailers

| ID | Reference | Requirement | State |
|---|---|---|---|
| H2-BODY-001 | 9113 §6.1; 8.1 | DATA is buffered only up to the configured decoded body limit; exceeding it yields 413 semantics and does not allocate unbounded memory. | Covered |
| H2-BODY-002 | 9113 §5.2 | Received DATA capacity is released as buffered data is consumed; body buffering cannot deadlock the connection. | Covered |
| H2-BODY-003 | 9113 §8.1 | Buffered request trailers are exposed through `Request::trailers`; they are never merged into ordinary request headers. | Covered |
| H2-BODY-004 | ADR 0012 | Per-stream body reading is bounded by the body-read deadline; timeout affects only that stream. | Covered |
| H2-BODY-005 | 9113 §6.1 | Empty and fixed-length request bodies decode identically to their HTTP/1.1 semantic representation. | Covered |

## Responses

| ID | Reference | Requirement | State |
|---|---|---|---|
| H2-RESP-001 | 9113 §8.2.2 | Connection-specific response fields (`connection`, `keep-alive`, `proxy-connection`, `transfer-encoding`, `upgrade`, and non-allowed `te`) are never sent on HTTP/2. | Covered |
| H2-RESP-002 | 9113 §8.1.1 | `HEAD`, 204, and 304 responses send no DATA; fixed bodies use a correct content length. | Covered |
| H2-RESP-003 | 9113 §8.3 | Application status, headers, empty/fixed bodies, and engine-owned date/content-length rules match H1 semantics where HTTP/2 permits them. | Covered |
| H2-RESP-004 | 9113 §5.2 | Streaming response bodies use h2 send-window backpressure; buffered data stays within configured/h2 send-buffer limits. | Covered |
| H2-RESP-005 | 9113 §8.1 | 101 is rejected as unsupported; only the engine's supported 100-continue informational response and final responses are emitted. | Covered |
| H2-RESP-006 | 9113 §5.4.2; ADR 0012 | A response-stream error resets the affected stream rather than making unrelated streams unusable. | Covered |

## Streams, flow control, and cancellation

| ID | Reference | Requirement | State |
|---|---|---|---|
| H2-STREAM-001 | 9113 §5.1; 8.1 | Concurrent streams on one connection dispatch independently through the existing service seam without blocking the connection driver. | Covered |
| H2-STREAM-002 | 9113 §5.1.2; 6.5.2 | Per-connection and global in-flight stream limits are enforced; an excess stream is reset as retryable `REFUSED_STREAM` without body buffering. | Covered |
| H2-STREAM-003 | 9113 §5.4.1–5.4.2 | Stream-local protocol, timeout, and reset errors do not terminate unrelated streams. | Covered |
| H2-STREAM-004 | 9113 §5.2; ADR 0006 | Receive and send flow-control windows are maintained by h2; Keldstone does not grow an unbounded stream response queue. | Covered |
| H2-STREAM-005 | 9113 §8.1; ADR 0006 | A peer RST_STREAM cancels an already-running handler by dropping its pipeline future and stops response delivery; local body-limit, body-timeout, and transport failures still reach the handler. | Covered |

## Resource limits and shutdown

| ID | Reference | Requirement | State |
|---|---|---|---|
| H2-LIM-001 | ADR 0012 | The initial per-connection stream limit is 32 and the per-server in-flight limit is 256; both are configurable and validated. | Covered |
| H2-LIM-002 | ADR 0012 | Buffered HTTP/2 request bodies, headers, and stream state remain within documented bounds under connection and stream limits. | Covered |
| H2-LIM-003 | ADR 0012 | `max_connections` applies before TLS/HTTP2 handshakes; handshaking connections consume permits. | Covered |
| H2-LIM-004 | ADR 0012 | H1-specific request-line, chunk-line, chunk-wire, and chunk-trailer limits are documented as not applicable to HTTP/2; only explicit H2 limits apply. | Covered |
| H2-SHUT-001 | 9113 §6.8; ADR 0012 | Shutdown sends GOAWAY, stops accepting new streams, and drains active streams until the shared shutdown grace expires. | Covered |
| H2-SHUT-002 | 9113 §6.8 | After the grace deadline, remaining streams are aborted/reset and the connection closes; cleanup releases all stream/connection limits. | Covered |
| H2-LIM-005 | ADR 0012 | A per-stream header-read timeout has no direct h2 equivalent; header-list/stream/connection limits are the compensating controls, and slow-HEADERS behavior is explicitly reviewed before M6.2 exit. | Accepted |

### Accepted limitation: slow HEADERS

The `h2` crate parses a complete header block before yielding a stream, so
Keldstone cannot apply a per-stream `header_read` deadline before dispatch.
M6.2 accepts this gap with compensating controls:

- `SETTINGS_MAX_HEADER_LIST_SIZE` is derived from `Limits.max_header_bytes`
  (32 KiB by default), and `Limits.max_header_count` is checked before
  application dispatch.
- The per-connection stream limit (32 by default) and per-listener in-flight
  limit (256 by default) bound admitted-stream work.
- The connection idle deadline runs from the last accepted application stream
  when no stream task is active. An incomplete header block does not create a
  stream task, so it cannot keep the connection alive past
  `keep_alive_idle` (30 s by default).
- `max_connections` bounds handshaking and header-stalled connections, and the
  transport handshake timeout bounds the TLS and HTTP/2 preface phases.

This limitation is recorded in ADR 0012 and must be revisited if the `h2` API
later exposes a header-phase hook.

### Cross-cutting evidence

- The pinned h2spec 2.6.0 run covers wire-level connection, frame, HPACK,
  pseudo-header, PING, and stream-concurrency requirements,
  including H2-CONN-001 through H2-CONN-006, H2-REQ-001, and H2-REQ-004.
- The shared accept loop acquires `max_connections` permits before transport
  dispatch. M6.1 TLS connection-permit tests therefore cover H2-CONN-007 and
  H2-LIM-003 for handshaking connections.
- H2-STREAM-001 is exercised by the h2spec concurrency/stream tests and by
  the framework's HTTP/2 route tests.

## Deferred and not applicable

- HTTP/3/QUIC.
- Server push and priority scheduling.
- Plain CONNECT and arbitrary extended CONNECT protocols; HTTP/2 WebSockets are
  supported through RFC 8441 when `websocket-http2` is enabled. HTTP/1.1
  Upgrade to h2c remains unsupported.
- Per-stream TLS/HTTP2 metrics and performance parity claims.
- Node adapter TLS/HTTP2 (outside M6; the follow-up is recorded in ADR 0013).
