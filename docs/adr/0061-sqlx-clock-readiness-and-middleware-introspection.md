# ADR 0061: SQLx clock parity, readiness grace, and middleware introspection

- Status: accepted; implemented for 1.1.1
- Date: 2026-12-30

## Context

1.1.0 introduced clock injection for the core session and idempotency
middleware, but the SQLx stores still used the host wall clock directly. A
middleware clock at a historical test epoch therefore disagreed with the store,
and sessions were immediately treated as expired. The same cycle added route-
scoped middleware without exposing it through `RouteMetadata`, the route
catalog, or `keldstone explain`.

The SQLx readiness helper also treated a saturated snapshot as final. With a
single-connection SQLite pool, a connection returned by the immediately
preceding operation may not appear in the idle list yet, producing a spurious
`Saturated`/503 result.

## Decision

- `SqlxSessionStore` and `SqlxIdempotencyStore` accept an `Arc<dyn Clock>` via
  `with_clock`. Store expiry, claims, completion, abort, and cleanup use that
  clock. Callers that inject the core middleware clock must pass the same clock
  instance to the store; this is documented on both clock builders.
- `check_pool_readiness` waits a short 10 ms grace window before reporting
  `Saturated`, then re-snapshots the pool. A genuinely checked-out connection
  still reports `Saturated`; a just-returned connection can become idle and be
  probed normally.
- Route-scoped middleware type names are recorded in `RouteMetadata` and in the
  route catalog's additive `middleware` field. `RouteDescriptor`'s public field
  layout is unchanged so the fix remains SemVer-compatible; `explain` prints
  the new label. Streaming route builders now preserve and apply route-scoped
  middleware as well.

## Consequences

- Applications with custom stores remain responsible for giving the store the
  same clock as the middleware; the SQLx stores now have a supported way to do
  so.
- A saturated readiness probe can take up to 10 ms longer than a direct
  snapshot. It never waits for a saturated pool to acquire a real operation.
- Route catalog output is backward-compatible: the `middleware` field is
  present only when a route has route-scoped middleware.
