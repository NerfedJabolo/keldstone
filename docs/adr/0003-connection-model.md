# ADR 0003: Connection and buffer model

- Status: Accepted
- Date: 2026-12-25

## Context

Most per-request cost in an HTTP framework comes from scheduling, copying,
unnecessary buffering, and work added by middleware. Keldstone's initial
HTTP/1.1 engine is expected to stay competitive with a minimal hyper server
without making the application API unsafe or contorted. Requests need bounded
memory and predictable behavior under slow clients and overload.

## Decision

1. One Tokio task owns one accepted connection for its entire HTTP/1.1
   lifetime. Requests on that connection are processed sequentially, including
   pipelined requests. Responses are written in request order; there is no
   per-request task or reader/writer task split for HTTP/1.1.
2. Read-ahead is bounded. A connection does not accumulate an unbounded queue
   of pipelined requests or body bytes while a handler is running. The next
   request is processed only after the previous response is finished.
3. Request heads, path fragments, header values, and bodies are borrowed from
   connection-owned reusable buffers. The connection does not read again or
   reuse those bytes until the handler finishes, so no reference-counting is
   needed on the hot path. Leftover pipelined bytes are moved to the front
   between requests. Copying happens only when a representation requires
   contiguous decoded chunks or an owned response body.
4. Request bodies are buffered, up to configurable global and per-route limits,
   before the typed handler is invoked. Response bodies can stream with
   backpressure. Request-body streaming is excluded from the first release.
5. Limits cover request line, header size and count, chunk metadata, body size,
   idle and slow reads, and response writes. A final close-signalling response
   half-closes the write side and drains remaining peer input for a bounded
   `close_drain` window so a TCP reset cannot discard that response. Handler
   execution timeouts are a framework-layer concern. Overload has explicit
   behavior; queues and buffers do not grow without bound.
6. On a steady-state keep-alive static GET, the in-house engine's parsing,
   routing, context construction, and built-in non-optional layers make no
   per-request heap allocations. The erased handler future is the only
   permitted per-request allocation. Optional functionality that must allocate
   is measured separately.
7. Built-in layers compose at startup rather than adding a boxed future per
   layer. A user-supplied dynamic or allocating layer is allowed but counted
   against its own documented budget rather than hidden in the baseline.
8. Application handlers are async. Blocking CPU work or blocking I/O inside a
   handler is the application's responsibility to offload; the framework
   documents this and does not silently spawn a thread per request.

## Consequences

- Head-of-line blocking on a single connection is intentional. A slow handler
  delays later pipelined requests on that connection, which matches HTTP
  response ordering requirements.
- Request uploads and streaming request bodies wait for a later milestone and
  must respect the same ownership and limit model when added.
- Tests need a counting allocator and real-socket integration tests; timing
  alone cannot enforce the allocation budget.
- Fallback engines will have different internal allocation behavior, so the
  allocation budgets are re-stated against the selected engine while budgets
  for Keldstone-owned layers remain.
