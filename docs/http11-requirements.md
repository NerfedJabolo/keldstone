# HTTP/1.1 requirements matrix

This document defines the protocol scope the engine must satisfy before a
framework API is exposed. It is a normative checklist, not a summary of what is
currently implemented. Rows start as **Planned** and move to **Covered** as
tests land; **Policy** rows choose one of the behaviors RFC 9112 permits.
**Partial** marks a row whose implemented clauses are tested but whose remaining
clause is deliberately deferred, and **Process** marks an operating rule rather
than a protocol behavior.

Normative references:

- [RFC 9110: HTTP Semantics](https://www.rfc-editor.org/rfc/rfc9110)
- [RFC 9112: HTTP/1.1](https://www.rfc-editor.org/rfc/rfc9112)
- [RFC 9111: HTTP Caching](https://www.rfc-editor.org/rfc/rfc9111) (only where
  semantics affect an origin server's framing; no cache is implemented)

## Verification convention

Each requirement is closed by one or more tests whose names start with the
requirement ID in snake case. For example, `H1-BODY-003` is covered by tests
named `h1_body_003_*`. A requirement is not complete because the implementation
"looks right"; the named tests must exist and pass. When a requirement has been
verified, its state changes to **Covered**. If a test is removed or found to be
testing something narrower than the row, the row returns to **Planned**.
`scripts/update-h1-status.mjs` refreshes the State column from test names;
rows that are intentionally not fully covered are pinned in that script.

Security requirements are also exercised by a request-smuggling corpus that
replays known ambiguous framing combinations through the parser and selected
wire-level tests. The corpus is versioned with the tests so regressions cannot
silently disappear.

## Deliberate strictness and origin-server policy

RFC 9112 permits several lenient parsing choices. Keldstone chooses the strict
option wherever ambiguity could create a request-smuggling difference between
recipients:

| Topic | Keldstone policy |
|---|---|
| Line endings | Accept CRLF only. A bare LF used as a line terminator or a bare CR inside a protocol element is rejected. |
| Request-line separators | Require single SP separators. Do not accept HTAB, VT, FF, or extra SP as separators. |
| Empty lines before the request line | Ignore a bounded number before the request line, as RFC 9112 recommends; more than the bound is an error. |
| Whitespace before a header field line | Reject instead of attempting to skip folded-looking input. |
| Obsolete line folding | Reject with 400; never unfold. |
| `Transfer-Encoding` plus `Content-Length` | Reject with 400 and close instead of applying the transfer coding alone. |
| Duplicate `Content-Length` | Reject every duplicate, including identical values. |
| Request transfer codings | Only `chunked` as the final coding is supported for requests. Other codings receive 501 and close. |
| HTTP/1.0 | No HTTP/1.0 keep-alive; close the connection after the response. Requests carrying `Transfer-Encoding` are rejected as faulty framing. |
| `Expect` | Only `100-continue` is supported; other expectations receive 417. For HTTP/1.0 the expectation is ignored. |
| Trailers | Parse the section with header limits; expose buffered trailers through `Request::trailers` but never merge them into semantic headers. |
| `Upgrade` / `CONNECT` | CONNECT is rejected. An `Upgrade` header alone never switches protocols; the optional Wave 4 WebSocket path may return 101 only with an attached application upgrade handler. |
| Request `Host` | For HTTP/1.1, require exactly one syntactically valid, non-empty Host, even when an absolute-form target carries an authority. |
| Absolute-form scheme | Accept an absolute-form target only when its scheme matches the listener (the cleartext HTTP/1.1 engine accepts `http`). |
| Unknown expectations / transfer codings | Respond with a final error and close; never ignore framing-relevant input. |

## Message syntax, versions, and request line

| ID | Reference | Requirement | State |
|---|---|---|---|
| H1-MSG-001 | 9112 §2.1–2.2 | Parse messages as octets. Delimit start-line and fields before interpreting text; do not perform Unicode parsing before framing is established. | Covered |
| H1-MSG-002 | 9112 §2.2 | Reject bare CR and bare LF in protocol elements. Accept CRLF line endings only. | Covered |
| H1-MSG-003 | 9112 §2.2 | Ignore at least one empty line (CRLF) received before the request line, up to a configured bound. | Covered |
| H1-MSG-004 | 9112 §2.2 | Reject whitespace between the start-line and the first field line with 400. | Covered |
| H1-MSG-005 | 9112 §2.2 | Any message that does not match the grammar, beyond the documented robustness exceptions, receives 400 and the connection is closed. | Covered |
| H1-MSG-006 | 9112 §2.3; 9110 §2.5 | Support HTTP/1.1 and HTTP/1.0. A syntactically valid unsupported version receives 505 and close; HTTP/0.9-style request lines receive 400. | Covered |
| H1-MSG-007 | 9112 §3 | Accept request lines of at least 8000 octets under the default limit. An over-limit request line receives 414 and close. | Covered |
| H1-MSG-008 | 9112 §3.1 | Parse the method as a case-sensitive token, preserve it, and reject invalid method tokens with 400. | Covered |
| H1-MSG-009 | 9112 §3 | Reject leading, trailing, or repeated whitespace in the request line with 400. | Covered |
| H1-MSG-010 | 9112 §2.1 | Require a terminal CRLF after the request line and an empty line after the header section. A missing empty line is incomplete input. | Covered |

## Request target, authority, and Host

| ID | Reference | Requirement | State |
|---|---|---|---|
| H1-TGT-001 | 9112 §3.2, §3.2.1 | Accept origin-form: an absolute path starting with `/`, optionally followed by `?` and a query. Reject an empty or non-origin path for origin-form. | Covered |
| H1-TGT-002 | 9112 §3.2 | Reject whitespace, control octets, and other invalid target octets with 400; never auto-encode a malformed target. | Covered |
| H1-TGT-003 | 9112 §3.2.2 | Accept absolute-form with a matching scheme and authority. Use the target authority for request routing and ignore the received Host field's value for that purpose. | Covered |
| H1-TGT-004 | 9112 §3.2, §3.2.2; 9110 §7.2 | An HTTP/1.1 absolute-form request still requires a single valid Host field. | Covered |
| H1-TGT-005 | 9112 §3.2.4; 9110 §9.3.7 | Accept `*` only for OPTIONS. `OPTIONS *` reaches the application's server-wide handler; `*` with any other method receives 400. | Covered |
| H1-TGT-006 | 9112 §3.2.3; 9110 §9.3.6 | Do not implement CONNECT tunneling. Reject CONNECT and close; reject authority-form targets on other methods with 400. | Covered |
| H1-HOST-001 | 9112 §3.2; 9110 §7.2 | For HTTP/1.1, a missing Host, multiple Host field lines, an empty Host, or a syntactically invalid Host receives 400. | Covered |
| H1-HOST-002 | 9110 §7.2 | For HTTP/1.0, Host is optional. If present, it must be a single valid field; duplicates or invalid values receive 400. | Covered |
| H1-HOST-003 | 9110 §7.2 | Validate `uri-host [ ":" port ]`: reg-name, IPv4, and bracketed IPv6 are accepted; userinfo, path, whitespace, control bytes, and malformed ports are rejected. | Covered |
| H1-HOST-004 | 9112 §3.3 | Derive the request authority from Host for origin-form and from the target for absolute-form. Expose the authority and scheme context to the framework without rewriting the wire target. | Covered |
| H1-UPG-001 | 9110 §7.8 | Never switch protocols from an `Upgrade` header alone. An application may return 101 only when it attaches a valid upgrade handler; otherwise Upgrade is ignored and a normal response is produced. | Covered |

## Header fields

| ID | Reference | Requirement | State |
|---|---|---|---|
| H1-FLD-001 | 9112 §5; 9110 §5.1 | Parse field names as case-insensitive tokens. Preserve original field bytes for raw access. | Covered |
| H1-FLD-002 | 9112 §5.1 | Reject whitespace between a field name and its colon with 400. | Covered |
| H1-FLD-003 | 9112 §5; 9110 §5.5 | Strip leading and trailing OWS, keep internal whitespace, allow empty values, allow HTAB and opaque obs-text, and reject CR, LF, NUL, and other disallowed control bytes. | Covered |
| H1-FLD-004 | 9112 §5.2 | Reject obsolete line folding with 400. | Covered |
| H1-FLD-005 | 9110 §5.3–5.4 | Enforce field-line size, total header bytes, and field count limits. Over-limit input receives 431 and close; fields are never silently truncated. | Covered |
| H1-FLD-006 | 9110 §5.3 | Preserve repeated fields in order. Do not generically merge them; field-specific combination belongs to consumers. | Covered |
| H1-FLD-007 | 9112 §2.2 | Reject a header section that begins after whitespace-preceded junk with 400. | Covered |

## Body framing and transfer codings

| ID | Reference | Requirement | State |
|---|---|---|---|
| H1-BODY-001 | 9112 §6 | Determine request-body presence only from Transfer-Encoding or Content-Length, independent of method. | Covered |
| H1-BODY-002 | 9112 §6.2; 9110 §8.6 | Parse Content-Length as one or more decimal digits. Reject signs, whitespace, empty values, non-decimal digits, and overflow without panicking. | Covered |
| H1-BODY-003 | 9112 §6.3; 9110 §5.4 | A valid Content-Length above the configured body limit receives 413 and close before buffering the body. Content-Length zero means no body. | Covered |
| H1-BODY-004 | 9112 §6.2 | Reject duplicate Content-Length fields, including identical duplicates, with 400 and close. | Covered |
| H1-BODY-005 | 9112 §6.1, §6.3 | Reject a request containing both Transfer-Encoding and Content-Length with 400 and close. | Covered |
| H1-BODY-006 | 9112 §6.1, §6.3 | For requests, require the final transfer coding to be chunked. If chunked is absent from the final position, respond 400 and close. Unsupported codings receive 501 and close. Chunked applied twice receives 400. | Covered |
| H1-BODY-007 | 9112 §6.1 | Reject an HTTP/1.0 request that carries Transfer-Encoding with 400 and close, regardless of any Content-Length. | Covered |
| H1-BODY-008 | 9112 §6.3 | With no Transfer-Encoding and no Content-Length, the request body is zero octets. Following octets belong to the next message, never to this one. | Covered |
| H1-BODY-009 | 9112 §6.3, §8 | Reject invalid framing with 400 and close. If the peer closes or times out before the declared body is complete, discard the message and close without reusing the connection. | Covered |
| H1-BODY-010 | 9110 §10.1.1 | For HTTP/1.1 requests with an indicated body and `Expect: 100-continue`, send 100 immediately after accepting the head, or send a final error. Never wait for the body before sending 100. HTTP/1.0 ignores the expectation. | Covered |
| H1-BODY-011 | 9110 §10.1.1 | Unknown or malformed expectations receive 417 and close. A 100-continue expectation with no body does not receive 100. | Covered |
| H1-BODY-012 | 9112 §6.3, §7 | Enforce the body limit while decoding, including chunked bodies. Once the limit is exceeded, stop buffering, send 413, and close. | Covered |
| H1-BODY-013 | 9112 §7.1.3 | Present decoded chunked content to the application as the request body; validated buffered trailers are available separately, and chunk metadata never appears in semantic headers. | Covered |

## Chunked transfer coding

| ID | Reference | Requirement | State |
|---|---|---|---|
| H1-CHUNK-001 | 9112 §7.1 | Parse the full chunked grammar: hex chunk-size, optional extensions, CRLF, exact chunk-data, CRLF, repeating chunks, zero-size last chunk, trailer section, and final CRLF. | Covered |
| H1-CHUNK-002 | 9112 §7.1, §7.1.3 | Reject malformed chunk sizes, overflow, missing CRLF after chunk data, and sign-prefixed or empty sizes with 400 and close. | Covered |
| H1-CHUNK-003 | 9112 §7.1.1 | Ignore unrecognized chunk extensions after validating their grammar and enforcing a total extension-length limit. | Covered |
| H1-CHUNK-004 | 9112 §7.1.2; 9110 §6.5 | Parse trailer fields with the same field syntax and limits as headers and retain them separately; never merge trailer fields into the header section. | Covered |
| H1-CHUNK-005 | 9112 §7.1.2 | Framing fields in trailers, including Content-Length and Transfer-Encoding, must not change message framing or trigger a second body read. | Covered |
| H1-CHUNK-006 | 9112 §7.1; 9110 §10.1.4 | The response writer sends chunked coding only to HTTP/1.1-or-later requests, terminates it with a zero chunk and final CRLF, and never uses it for HTTP/1.0 or for 1xx/204 responses. | Covered |

## Connection management and pipelining

| ID | Reference | Requirement | State |
|---|---|---|---|
| H1-CONN-001 | 9112 §9.3 | HTTP/1.1 connections persist by default. HTTP/1.0 connections close after the response; Keldstone does not honor HTTP/1.0 keep-alive. A response that closes carries `Connection: close` unless it is 1xx. | Covered |
| H1-CONN-002 | 9112 §9.2–9.3 | Process pipelined requests sequentially and send their responses in request order. Do not process the next request before the previous response is complete. | Covered |
| H1-CONN-003 | 9112 §9.3.2 | Bound pipelined read-ahead. A client cannot force unbounded buffering of future requests while a handler runs. | Covered |
| H1-CONN-004 | 9112 §9.3 | Read the complete request body or close before reusing the connection. Never treat leftover body octets as a new request. | Covered |
| H1-CONN-005 | 9112 §9.6 | If a request contains `Connection: close`, send its response (with close), close the connection, and process no later pipelined requests. If the server decides to close, send `Connection: close` and likewise stop. | Covered |
| H1-CONN-006 | 9112 §9.6 | Close without losing the final response: half-close and drain where feasible rather than immediately resetting the connection. | Covered |
| H1-CONN-007 | 9112 §9.2 | Keep informational responses (1xx) associated with the correct request and before the final response. Never write a response without a request. | Covered |
| H1-CONN-008 | 9112 §9.6 | A client half-close does not delimit a request. A complete request received before the half-close still receives its response. | Covered |
| H1-CONN-009 | 9112 §9.4–9.5; 9110 §2.3 | Enforce idle, header, body, and response-write timeouts. A timed-out partial request may receive 408 before closing; an idle keep-alive connection closes. | Covered |
| H1-CONN-010 | 9112 §8 | Once framing is uncertain, the connection is never reused. An error response may precede the close. | Covered |
| H1-CONN-011 | Plan (ADR 0003) | Graceful shutdown stops accepting, signals closure on idle/active connections, drains in-flight responses up to a deadline, and reports completion. | Covered |
| H1-CONN-012 | Plan (ADR 0003) | Bound connection concurrency and outstanding per-connection work. Overload rejects or waits under an explicit limit, with no unbounded queues. | Covered |

## Response syntax and semantics enforced by the engine

| ID | Reference | Requirement | State |
|---|---|---|---|
| H1-RESP-001 | 9112 §4 | Emit `HTTP/1.1 SP status-code SP [reason-phrase] CRLF`. Include the space after the status code even when the reason phrase is empty. Never emit invalid reason bytes. | Covered |
| H1-RESP-002 | 9112 §6.3; 9110 §8.6 | Never emit a body for HEAD, 1xx, 204, or 304. Never emit Content-Length or Transfer-Encoding in 1xx or 204 responses. HEAD and 304 length metadata, when present, must describe the corresponding GET body. | Covered |
| H1-RESP-003 | 9112 §6.3; 9110 §8.6 | Known-length responses include Content-Length. Streaming responses use chunked coding for HTTP/1.1 and close-delimited framing for HTTP/1.0. A response with no declared length is not marked persistent. | Covered |
| H1-RESP-004 | 9112 §6.1 | Never send Transfer-Encoding to an HTTP/1.0 request, and never send it in 1xx or 204 responses. | Covered |
| H1-RESP-005 | 9110 §5.6.7 | An origin server with a clock sends a valid Date field on 2xx, 3xx, and 4xx responses. It may send Date on 1xx and 5xx responses. | Covered |
| H1-RESP-006 | 9112 §11.1; 9110 §5.5 | Validate header names, header values, status codes, and reason phrases at the API boundary. Reject CR, LF, NUL, and invalid control bytes so an application value cannot split a response. | Covered |
| H1-RESP-007 | 9112 §9.6 | When the engine will close after a response, it sends `Connection: close` on that final response and does not process further input. | Covered |
| H1-RESP-008 | 9112 §6.1; 9110 §10.1.1 | Interim responses can precede a final response, and a final response is sent once. When a response write fails, writes stop and a response body stream is dropped. In-flight handler cancellation on a peer FIN or reset is not performed; see the deferred note below. | Partial |
| H1-RESP-009 | 9112 §6.3 | Suppress HEAD response bodies at the engine boundary even if the application supplied a body; preserve the metadata needed by a client to interpret the HEAD response. | Covered |

## Error mapping and security

| ID | Reference | Requirement | State |
|---|---|---|---|
| H1-ERR-001 | 9112 §2.2, §6, §9.6 | Use stable mappings: malformed message/framing -> 400; target too long -> 414; header field section too large -> 431; body too large -> 413; unsupported HTTP version -> 505; unsupported transfer coding -> 501; unsupported expectation -> 417. Close whenever framing is uncertain. | Covered |
| H1-ERR-002 | 9112 §11.1 | Response splitting is prevented by construction: only validated header/status/reason values reach the wire. | Covered |
| H1-ERR-003 | 9112 §11.2 | A regression corpus covers conflicting Content-Length/Transfer-Encoding, duplicate lengths, whitespace variations, obsolete folding, bare line endings, malformed hosts, and oversized metadata. Every ambiguous input is either rejected or handled exactly once. | Covered |
| H1-ERR-004 | 9110 §5.4 | Oversized or invalid field input is rejected, never silently dropped in a way that could change framing. | Covered |

## Engine engineering requirements beyond a single message

These come from the approved plan and ADRs rather than an RFC MUST. They are
gates for M1 just like the protocol rows.

| ID | Reference | Requirement | State |
|---|---|---|---|
| H1-ENG-001 | ADR 0003 | On a steady-state keep-alive static GET, parsing allocates no heap memory per request and buffers are reused across requests. | Covered |
| H1-ENG-002 | ADR 0003 | The parser exposes borrowed views into owned request buffers; reading headers or path does not force eager copies. | Covered |
| H1-ENG-003 | ADR 0001, ADR 0004 | The raw dispatch seam accepts semantic requests and returns streamed or fixed responses without leaking HTTP/1.1 wire types into the framework layer. | Covered |
| H1-ENG-004 | Plan | A fuzzed parser and connection state machine produce no panics, no unbounded allocations, and no accepted ambiguous framing. | Covered |
| H1-ENG-005 | ADR 0004 | Implementations that fail a gate after their bounded optimization pass are eligible for the engine fallback; the conformance rows in this document remain mandatory after a fallback. | Process |

## M1 gate evidence

Recorded 2026-12-25:

- **State:** 75 Covered, 1 Partial (H1-RESP-008), 1 Process (H1-ENG-005).
- **Engine tests:** `cargo test -p keldstone-http` runs 73 unit tests, 24
  real-socket wire tests, and the allocation audit. `cargo clippy
  --workspace --all-targets -- -D warnings` is clean.
- **Allocation audit (H1-ENG-001):** `tests/allocation.rs` runs the server on
  an isolated current-thread runtime with a per-thread counting allocator,
  warms up one keep-alive connection, and resets the counter. Ten measured
  static GET requests on that connection caused **0** server-thread heap
  allocations. The test fails if any allocation is recorded.
- **Randomized inputs (H1-ENG-004):** deterministic smoke-fuzz tests feed
  20,000 random/variant request heads to the parser, 15,000 random inputs to
  the chunk decoder, and 48 random connections to a live server. No case
  panicked or killed the server. Coverage-guided campaigns on 2026-12-25 added
  1,767,505 request-head executions, 830,249 chunked-body executions, and
  1,387,709 query/route executions without a crash or sanitizer finding; the
  targets and reproduction commands are in `fuzz/`.
- **Differential valid traffic:** `benchmarks/scripts/differential.mjs` sent 10
  valid GET, HEAD, parameterized, fixed-body, and chunked-body cases to the
  hyper baseline and the in-house engine baseline. All 10 matched on status,
  body, and representation headers.
- **Performance:** the M1 engine viability gate is recorded in
  [2026-12-25 M1 engine gate](../benchmarks/results/2026-12-25-m1-engine-gate.md).
  The M4 hardening measurements are recorded in
  [2026-12-25 M4 Rust v1 gate](../benchmarks/results/2026-12-25-m4-rust-v1-gate.md).
  The dedicated-host throughput/p99 parity gate could not be certified on this
  shared host; pinned CPU-cost probes were within measurement noise of hyper.
  The in-house engine is retained and the ADR 0004 fallback was not invoked,
  but no performance-parity claim is published.
- **Known partial:** H1-RESP-008's disconnect wording is narrowed above and the
  deferred cancellation clause is explained below.

## Deferred or not applicable

- **CONNECT tunneling**: not implemented; CONNECT is rejected. WebSocket
  upgrades are implemented behind the optional `websocket` feature over
  HTTP/1.1/TLS; `h2c` Upgrade remains unsupported.
- **HTTP/2 and HTTP/3**: separate opt-in transports in the same crate; HTTP/3
  over QUIC is documented in [ADR 0020](adr/0020-http3-over-quic.md). The
  HTTP/2 connection preface is an unsupported version for this engine.
- **TLS**: not part of the HTTP/1.1 parser/engine scope. M6.1 adds an optional
  TLS transport outside it; connection code remains generic over Tokio byte
  streams.
- **Request-body streaming** is an opt-in server mode with explicit raw routes;
  bodies remain buffered by default. Buffered request trailers are exposed
  through `Request::trailers` and are never merged into semantic headers;
  multipart parsing is the optional framework `multipart` feature.
- **Cache semantics, conditionals, range requests, content negotiation,
  authentication, redirects, and method semantics above the engine**: these
  belong to RFC 9110/9111 and the framework layer, not the HTTP/1.1 framing
  engine. The engine carries the relevant fields and suppression rules.
- **Intermediary duties**: Keldstone is an origin server. Forwarding, tunnel,
  proxy authentication, and cache-key rules in RFC 9110/9111 do not apply while
  Keldstone is not acting as an intermediary.
- **HTTP/1.0 keep-alive**: explicitly not honored; see the policy table.
- **411 Length Required**: not emitted by the engine. A request without
  Transfer-Encoding or Content-Length has a zero-length body, as RFC 9112
  §6.3 requires. Applications can still reject bodyless requests.
- **Active cancellation of an in-flight handler on peer disconnect** is
  deferred and tracked as partial under H1-RESP-008. A peer FIN may be a
  half-close and that client can still await the response, so FIN is not an
  abort signal (H1-CONN-008). Detecting a reset while no write is in progress
  would require transport-specific monitoring. Writes stop and streaming
  bodies are dropped when a write fails; server shutdown grace expiry still
  aborts connection tasks and drops their in-flight handler futures.
