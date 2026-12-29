# 0056. Wave-three ecosystem and application services

- Status: Accepted
- Date: 2026-12-28

## Decisions

- Add `keldstone-tower`, an optional buffered bridge from Tower services to
  Keldstone raw routes/middleware and back from a Keldstone `App` to a Tower
  service. Request and response bodies are bounded; streaming, WebSockets,
  gRPC, and trailers are not bridged in the first slice. Core gains no Tower
  dependency.
- Upgrade `keldstone-flags` with runtime `FlagStore`/`FlagHandle` reload/replace
  support while preserving static `FlagSet` APIs. Reloads are atomic,
  panic-isolated, and keep the last known good generation. Rules add
  allow/deny subject lists and stable `(flag, subject)` percentage rollouts;
  evaluation remains in-process with no hosted control plane.
- Add `keldstone-cache` with typed TTL entries, tags/prefix invalidation,
  stale-while-revalidate, per-key singleflight, bounded entries and in-flight
  loaders, and optional Redis storage using explicit key/tag indexes rather
  than request-path scans.
- Add `keldstone-lease` with fenced try-acquire, renew, release, expiry, and
  monotonic fencing tokens plus memory, PostgreSQL table, and Redis
  compare-and-expire/release backends. Leases are a coordination primitive,
  not a workflow/queue or exactly-once guarantee.
- Add `keldstone-i18n` with bounded Accept-Language negotiation, JSON/TOML or
  in-memory catalogs, named interpolation, locale middleware/extensions, and
  additive hooks for Problem Details details, auth email copy, and templates.

## Boundaries

WASM route execution, signed panel actions, durable operation replay, and
explicit migration-drift tooling are not part of this wave's implemented
scope. Buffered Tower bridging excludes streaming and upgrade transports.
Localization does not provide ICU plurals/gender or automatic framework
translation. Cache singleflight is process-local and Redis cache does not
support Redis Cluster slot layouts. Lease fencing only protects consumers that
record and enforce fencing tokens.
