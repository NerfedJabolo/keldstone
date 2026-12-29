# ADR 0001: HTTP engine boundary and replaceable backend

- Status: Accepted
- Date: 2026-12-25

## Context

Keldstone's primary performance bet is a custom HTTP/1.1 engine on Tokio. Existing
HTTP servers are mature and highly optimized, so owning the parser, framing,
and connection lifecycle is justified only if it produces measurable value and
does not compromise correctness. The framework also needs room for the Node
adapter and later TLS and HTTP/2 support without rewriting routing, contracts,
or user-facing APIs.

## Decision

1. The initial engine is written in-house in `keldstone-http`. Tokio provides the
   runtime and sockets. Low-level utility crates such as `bytes`, `http` value
   types, `memchr`, `serde`, and `tracing` are allowed. The initial path does
   not use an existing HTTP server or middleware framework, including hyper,
   Axum, Actix, or a Tower server stack.
2. The engine owns HTTP/1.1 message parsing, request framing, header handling,
   response encoding, connection persistence, limits, and timeouts. Its
   normative scope is recorded in `docs/http11-requirements.md`. HTTP/2, TLS,
   upgrades, and CONNECT are outside the initial engine.
3. The engine exposes a raw dispatch seam over Keldstone-owned request and
   response types. Routing, contracts, context, middleware, and errors live
   above that seam and do not depend on parser or wire types. The public
   `keldstone` API does not expose engine internals.
4. Connection handling is generic over Tokio byte streams so TLS can wrap the
   transport later. Wire framing stays in the engine so another protocol
   version can reuse the layer above it. No generic protocol abstraction is
   built before it has a second implementation.
5. Hyper is a pre-approved fallback backend behind the same seam. The fallback
   procedure, including re-baselining performance gates, is defined in
   ADR 0004. Correctness or security problems that make the in-house engine
   unfit can trigger an immediate fallback decision.

## Consequences

- Correctness of the HTTP/1.1 parser and framing is a first-class release gate;
  the project cannot borrow hyper's parser assurance while the initial path is
  in use.
- The engine has a real conformance and fuzzing obligation before any framework
  API is exposed.
- A fallback engine must satisfy the same externally observable behavior.
  Tests that assert internal parser state may have to be replaced, but wire
  tests, limits, and connection behavior remain.
- The Node adapter can reuse the engine and router without depending on the
  Rust contract system.
- The performance case for the custom engine must be demonstrated against the
  recorded hyper baseline, not assumed.

