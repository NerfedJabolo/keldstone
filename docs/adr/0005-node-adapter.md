# ADR 0005: Node adapter boundary and bridge model

- Status: Accepted; amended by ADR 0010 for the shipped Node adapter
- Date: 2026-12-25

## Context

TypeScript is optional for Keldstone. The generated typed client lets TypeScript
consumers call Rust-defined services without a Node server, but TypeScript
developers should also be able to write handlers. Running arbitrary JavaScript
inside the Rust server would require an embedded engine, a second runtime, and
a module ecosystem. A Node.js addon lets JavaScript execute in its normal
runtime while Rust keeps the sockets and protocol path.

## Decision

1. The Node adapter is a separate optional crate and package shipped after the
   Rust framework is stable. It serves TypeScript-only applications. Rust and
   TypeScript routes are not mixed in one server.
2. Rust owns listeners, HTTP parsing, body buffering, and route matching. Routes
   are registered from TypeScript before `listen` and the table is frozen once
   serving starts. Path syntax and matching semantics match Keldstone's Rust
   router.
3. JavaScript executes only on Node's main thread. Requests reach it through a
   bounded N-API thread-safe queue; engine threads never invoke JavaScript or
   block waiting for it. One handoff carries the request metadata and buffered
   body, and the handler completion returns the response.
4. The handoff queue is bounded. Saturation sheds load with 503 rather than
   growing memory. Timeouts and client disconnects cancel pending work and are
   surfaced to handlers. Failures become sanitized Problem Details responses.
5. The TypeScript wrapper builds typed contexts from Standard Schema validators
   for params, query, and body. Validation happens in TypeScript; Rust does not
   reinterpret Standard Schema. Validation issues map to the same Problem
   Details shape as Rust.
6. The buffered path avoids Web `Request` and `Response` objects. TypeScript
   handlers receive the typed context and return values or explicit response
   helpers. v1 handles buffered request and response bodies; streaming
   responses come after that path is stable.
7. The adapter supports active Node.js LTS releases with stable N-API and ships
   prebuilt platform binaries. Deno and Bun are out of scope. One server
   instance owns one JavaScript thread and one engine; scaling is by
   independent worker processes.
8. Before the full TypeScript API is built, a bridge spike benchmarks handoff
   designs against Fastify. ADR 0004 governs the fallback if the parity gate
   cannot be met after the budgeted redesign.
9. Generated clients cover Rust-defined routes first. Generating clients for
   TypeScript-only routes is not part of the adapter's first version.

## Consequences

- The TypeScript experience depends on Node tooling and Node LTS support. That
  is an explicit trade for runtime compatibility and a practical first release.
- JavaScript throughput is bounded by the single Node main thread. The adapter
  cannot remove that ceiling; it can only make the Rust side and bridge
  efficient and scale by processes.
- The engine and router crates must remain usable without the Rust contract
  layer, because the Node adapter needs routing and HTTP but not the typed Rust
  handler system.
- A Node-native fallback adapter, if ever selected, must preserve the public
  TypeScript API even though its foundation changes.

## Amendment (ADR 0010, 2026-12-25)

The shipped Node adapter uses the Node-native HTTP fallback accepted in
ADR 0010 after the N-API bridge missed the performance gate. The bridge
requirements above (Rust-owned sockets, N-API handoff, and prebuilt native
platform packages) describe the bridge spike, not the shipped adapter. The
public route, validation, response, and error contract is preserved; the
adapter now runs on `node:http` and is pure JavaScript. The Rust framework and
its in-house engine are unchanged.
