# ADR 0009: Node adapter handoff and validation boundary

- Status: Superseded by ADR 0010
- Date: 2026-12-25

> The N-API bridge design in this record was implemented and benchmarked,
> then rejected by the M5 performance gate. The shipped Node adapter uses the
> Node-native fallback in
> [ADR 0010](0010-node-adapter-node-native-fallback.md). This record is kept
> for the bridge-spike history.

## Context

ADR 0005 defines the Node adapter boundary: Rust owns sockets, HTTP parsing,
body buffering, and routing; JavaScript runs only on Node's main thread; the
bridge is bounded and cannot block engine threads on JavaScript. M5 needs a
concrete handoff, completion, cancellation, and validation design that meets
those constraints and the Fastify performance gate.

## Decision

1. **Native shape:** `crates/keldstone-node` is an N-API addon built on
   napi-rs. It serves requests through the existing `keldstone-http` engine and
   matches routes with the same `keldstone-core` router and route-pattern syntax
   as the Rust framework. Routes are passed to the native server once at
   `listen()` and cannot change after the native table is built.
2. **Request handoff:** Each matched request produces one `DispatchRequest`
   carrying the route id, request id, method, path, decoded path values,
   flattened decoded query pairs, flattened lowercase headers, and the
   buffered body. A bounded N-API threadsafe function invokes one JavaScript
   dispatch function on the Node main thread. A semaphore with the configured
   `maxInFlight` limit bounds queued and running work; exhaustion answers 503
   Problem Details before dispatching.
3. **Synchronous and asynchronous completion:** A synchronous handler return
   travels back through the TSFN call return value and resolves the waiting
   Rust request without a second JavaScript-to-Rust call. When the wrapper
   observes a Promise (including async validation), JavaScript calls the
   exported `complete(requestId, response)` function later; the Rust side
   waits on a per-request oneshot. The completion map is keyed by a
   monotonically increasing id representable in a JavaScript number. A
   completion after timeout or shutdown is ignored.
4. **Timeouts and cancellation:** The Rust side enforces the request deadline
   and finishes with 504 Problem Details. It also sends one cancellation
   message through the same dispatch function carrying the request id.
   JavaScript flags the pending request and aborts its lazily created
   `AbortSignal`. The handler sees cancellation only if it observes that
   signal. A synchronous handler blocks the Node main thread and therefore
   cannot observe cancellation until it returns.
5. **Validation boundary:** JavaScript owns Standard Schema v1 validation for
   params, query, and body. The wrapper validates all configured schemas,
   collects issues, and maps paths to `#/params`, `#/query`, or `#/body`
   JSON pointers. Validator issue codes are not interpreted; the stable code
   is `invalid`. JSON request bodies are parsed in TypeScript, with malformed
   or invalid UTF-8 JSON producing the Rust framework's `invalid_json` shape.
   Validation output values replace raw context values.
6. **Response boundary:** Handlers return JSON-compatible values or opaque
   helpers (`json`, `text`, `raw`, `empty`, `redirect`, `problem`). The native
   response is a status, validated headers, and a buffered body. Unknown
   thrown values become sanitized 500 Problem Details; explicit `HttpError`
   values control a Problem Details status/title/detail. Native routing,
   saturation, timeout, and validation failures use the same Problem Details
   shape as the Rust framework.
7. **Disconnect semantics:** Peer FIN is not treated as an abort, because it
   may be a half-close while the client still waits for the response
   (ADR 0006). Reset detection while no write is in progress remains deferred.
   Timeouts and graceful shutdown are the v1 cancellation mechanisms.
8. **Handoff benchmarks:** Before the public TypeScript API, a raw binding
   benchmark compared synchronous direct returns and asynchronous completion
   on the reference workloads. The final adapter benchmark uses asynchronous
   handlers to match the Fastify baseline style and also measures the
   synchronous fast path. Results are recorded in the M5 gate report.

A second bridge variant returned responses as JavaScript Promises through the
TSFN and awaited them in Rust, removing the explicit `complete` call and
completion map. It was also measured and also missed the reference gate; see
ADR 0010 and the M5 gate report.

## Consequences

- A JavaScript handler's throughput is bounded by the Node main thread; Rust
  can keep the socket and HTTP path busy around it and shed excess work with
  503 rather than growing unbounded queues.
- Sync handlers avoid a completion round trip and are the faster path; async
  handlers require an additional N-API completion call.
- Standard Schema vendors keep their validation semantics, but adapter
  clients see a single stable issue code (`invalid`) and the shared Problem
  Details pointers instead of vendor-specific issue codes.
- The adapter's buffered v1 path uses `Buffer` and plain objects, not Web
  `Request`/`Response` objects. Streaming bodies remain future work.
- Client-disconnect cancellation cannot be stronger than the engine's
  documented peer-disconnect behavior without a transport-aware cancellation
  feature.

See ADR 0005 for the package boundary and ADR 0006 for peer-disconnect
semantics. The M5 performance measurements and decision are in
[the M5 gate report](../../benchmarks/results/2026-12-25-m5-node-adapter-gate.md).
