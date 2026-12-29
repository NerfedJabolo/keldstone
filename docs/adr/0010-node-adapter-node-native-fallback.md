# ADR 0010: Node adapter Node-native HTTP fallback

- Status: Accepted
- Date: 2026-12-25
- Supersedes: [ADR 0009](0009-node-adapter-handoff.md) for the shipped Node
  adapter
- Amends: [ADR 0005](0005-node-adapter.md)

## Context

ADR 0004 requires the Node adapter to match or beat Fastify on its reference
JSON workload before it ships, and defines a fallback path when the N-API
bridge misses that gate after the bridge spike and one bounded redesign. ADR
0005 originally specified a Rust-owned HTTP/N-API adapter, with Rust owning
sockets and protocol parsing and JavaScript running on Node's main thread.

The bridge was implemented and measured. Its first handoff used synchronous
direct returns plus an explicit `complete(requestId, response)` call for
asynchronous handlers. A second, bounded redesign returned JavaScript Promises
through the threadsafe-function return value and awaited them in Rust, removing
the completion call and native pending map. Both missed the reference JSON
gate. The measured evidence is in the
[M5 gate report](../../benchmarks/results/2026-12-25-m5-node-adapter-gate.md);
the principal runs were:

| Attempt | Adapter JSON req/s | Fastify JSON req/s | Adapter p99 | Fastify p99 |
|---|---:|---:|---:|---:|
| Full M5 gate, direct completion | 77,333 | 88,420 | 1.667 ms | 1.376 ms |
| Focused JSON, direct completion | 73,113 | 90,865 | 1.446 ms | 1.345 ms |
| Focused JSON, synchronous fast path | 82,742 | 85,778 | 1.095 ms | 1.567 ms |
| Focused JSON, Promise handoff | 67,909 | 89,964 | 5.939 ms | 1.362 ms |

The focused runs used the public adapter with asynchronous handlers except for
the explicit synchronous fast-path row, plus the recorded Fastify baseline.
The host was shared, so these numbers are not a dedicated-host certification;
however, the bridge did not establish the required parity, and the fallback
policy says not to ship a slower adapter to preserve the original
architecture.

The Node-native fallback was then implemented and optimized after an initial
GC/tail regression. Its final five-trial pinned reference run passed the gate:
82,607 req/s and 1.509 ms p99 for the adapter versus 69,950 req/s and
1.749 ms p99 for Fastify. A subsequent seven-trial run with explicit per-process
CPU/memory ceilings found parity instead of a clear win: 71,832 vs 70,149
req/s, with a paired median ratio of 100.3% and a range of 84.6%-112.0%. The
18% margin in the earlier run was host-load variance. Run-to-run host
variance remained large throughout. The
[gate report](../../benchmarks/results/2026-12-25-m5-node-adapter-gate.md) and
[resource-capped recheck](../../benchmarks/results/2026-12-26-m5-node-adapter-resource-capped.md)
record the full history; neither is a dedicated-host performance
certification.

## Decision

The shipped Node adapter uses Node's built-in HTTP server (`node:http`) behind
the same TypeScript API. The N-API bridge and its Rust HTTP path are retained
only as experimental benchmark evidence; the `keldstone-node` package does not
load or depend on a native addon.

1. **Transport:** `node:http` owns listeners, HTTP/1.1 parsing, connection
   management, and response framing. The adapter compiles and freezes routes
   at `listen()` and answers routing errors before invoking JavaScript
   handlers.
2. **Routing and decoding:** A TypeScript router mirrors the Rust router's
   static-priority, parameter, catch-all, backtracking, automatic HEAD, and
   automatic OPTIONS rules. Path and query decoding follows the Rust
   framework's percent-decoding and form-query behavior. Rust and TypeScript
   route systems remain separate; TypeScript routes are not mixed into a Rust
   `App`.
3. **Runtime:** JavaScript executes on Node's main thread as before. The
   public TypeScript API is unchanged: `createServer`, route helpers, Standard
   Schema validators, response helpers, `HttpError`, `requestTimeoutMs`,
   `maxInFlight`, `onError`, and the shared Problem Details shapes. Handler
   contexts expose lazy `headers` and `signal` properties.
4. **Timeouts and cancellation:** The adapter enforces `requestTimeoutMs` with
   a timed sweep, returns 504 on expiry, and aborts `ctx.signal` when the
   handler observes it. When a handler accesses `signal`, the adapter also
   listens for client abort and response close and aborts the signal on a
   disconnect. Peer FIN of a completed request is not treated as an abort
   (ADR 0006).
5. **Limits and backpressure:** `maxInFlight` bounds matched requests in
   progress and returns 503 when saturated. Request bodies are buffered to a
   16 MiB limit and otherwise return 413. Responses remain buffered; streaming
   and Web `Request`/`Response` objects are not introduced.
6. **Response transport:** Helpers continue to construct validated response
   descriptors. The Node transport filters transport-owned headers,
   precomputes content length and lower-case header groups, and lets Node add
   framing headers. Handler responses keep the same status, body, and custom
   header contract.
7. **No native packaging requirement:** The package is pure ESM TypeScript and
   has no prebuilt platform binaries. This resolves the bridge plan's
   platform-package requirement rather than carrying both packaging mechanisms.
   Active Node LTS releases remain the support target (CI covers Node 22 and
   24).

## Consequences

- The Node adapter no longer exercises the in-house Rust engine or N-API. Its
  HTTP behavior, header limits, parser errors, and connection semantics are
  Node's, not the Rust engine's. The Rust framework and its engine are
  unchanged.
- The N-API bridge in `crates/keldstone-node` is an experimental benchmark
  artifact, not a shipping surface. Its platform packaging requirement is not
  part of the adapter release.
- Routing and input-decoding parity now depends on TypeScript code. The adapter
  tests cover route priority, backtracking, method resolution, capture
  decoding, query repetition, `__proto__` safety, validation, timeout, and
  cancellation.
- The adapter has a JavaScript-main-thread ceiling. Scaling remains by
  independent worker processes.
- Future transport features (TLS, HTTP/2, streaming, or a Rust engine
  handoff) can be added behind the same TypeScript API; they would need a new
  performance-gate decision.

## Verification

The reference gate and the bridge-fallback measurements are recorded in the
[M5 gate report](../../benchmarks/results/2026-12-25-m5-node-adapter-gate.md).
The adapter test suite includes Node-native routing, validation, response,
timeout, saturation, and disconnect cases:

```sh
pnpm --filter keldstone-node test
```

CI runs that suite on Node 22 and 24 without requiring a Rust toolchain.
