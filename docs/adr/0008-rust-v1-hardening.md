# ADR 0008: Rust v1 constraints, built-ins, and gate disposition

- Status: Accepted
- Date: 2026-12-25

## Context

ADR 0002 committed to a small set of scalar input constraints, and the M2
framework guide listed application built-ins as future work. Rust v1 needs
those decisions recorded without adding a boxed per-request middleware layer
or making the typed fast path pay for unused policy. The M4 performance gate
also requires a disposition when the dedicated-host environment is unavailable.

## Decision

1. **Constraints:** `#[input(path|query, min = ..., max = ..., min_len = ...,
   max_len = ...)]` adds compile-time scalar constraints to path and query
   fields. Numeric bounds apply to numeric fields and `Option<T>`; length
   bounds apply to `String` (Unicode scalar count) and `Vec<T>` (element
   count). Violations use stable `minimum`, `maximum`, `min_length`, and
   `max_length` codes with the existing field pointers. Constraints are
   enforced by generated decoding code through `NumericConstraint` and
   `LengthConstraint` traits; unsupported attribute/type combinations fail at
   compile time. Body constraints remain a serde/JsonSchema concern. Manifest
   version 1 does not encode these constraints, and generated clients do not
   enforce them.
2. **Built-ins:** request ids, CORS, gzip compression, and tracing are opt-in
   `App::with_*` configurations applied at the application boundary. They are
   checked inline around dispatch rather than registered as boxed future
   layers, so disabled built-ins add no per-request future boxing. Request ids
   are generated UUID v4 values by default; a valid incoming header is trusted
   only with `accept_incoming(true)`. The id is stored in typed and raw request
   extensions and echoed in the response header.
3. **CORS:** preflights (`OPTIONS` with `Origin` and
   `Access-Control-Request-Method`) are handled before routing. Allowed
   preflights and disallowed preflights both return `204`; only allowed ones
   carry grant headers. Actual requests with a disallowed origin are served
   without CORS headers. Exact origins, wildcard origin, methods, header
   allow-lists, exposed headers, credentials, and max age are configurable.
   Wildcard origins with credentials reflect the origin instead of emitting
   `*`.
4. **Compression:** gzip is applied only to complete buffered responses with a
   compressible media type, at least the configured minimum size, no existing
   `Content-Encoding`, and an accepting `Accept-Encoding`. Streaming bodies
   pass through unchanged. Compression runs synchronously on the request task.
5. **Tracing:** one opt-in `tracing` info event is emitted per completed
   request with method, path, status, latency, and optional request id. The
   application installs a subscriber; no event is emitted when tracing is not
   configured.
6. **Gate disposition:** the dedicated-host throughput/p99 parity gate was not
   available on the development laptop. Pinned single-core CPU-cost probes were
   within measurement noise of hyper, so no reliable gate miss was
   established; the hyper fallback was not invoked. The gate remains
   uncertified and no performance-parity claim is published. The decision and
   measurements are in
   [the M4 gate report](../../benchmarks/results/2026-12-25-m4-rust-v1-gate.md).

## Consequences

- Built-ins remain optional and keep the allocation evidence for the default
  path intact.
- User-defined application-wide middleware and route groups remain out of
  scope for v1; route layers and the built-in boundary cover the documented
  surface. Post-M6 Wave 1 extends this surface; see
  [ADR 0014](0014-wave1-routing-middleware-and-inputs.md).
- Scalar constraints are server-side policy, not a generated-client validation
  contract. Adding them to a later manifest version requires an explicit
  versioned extension.
- Rust v1 can ship functionally while the performance certification remains
  open; any future performance claim requires the dedicated-host rerun first.
