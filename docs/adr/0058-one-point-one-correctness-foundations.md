# ADR 0058: 1.1.0 correctness foundations

- Status: accepted; implemented for 1.1.0
- Date: 2026-12-30

## Context

Keldstone 1.0.1 fixed the first contract-safety and CLI-routing findings, but
several correctness guarantees still depended on host time, ad-hoc 32-bit
schema overrides, hand-mounted peer-cancellation tests, and route-group-only
middleware. The 1.1.0 release makes those guarantees explicit and testable
without changing existing defaults.

## Decisions

### Deterministic time

Public stateful services accept an `Arc<dyn keldstone_clock::Clock>` through a
`with_clock` builder. Existing constructors keep `SystemClock`, so current
applications are unchanged. Services that cannot take a clock in their public
type expose `*_at(now)` functions or equivalent explicit-time seams. Internal
monotonic protocol timers, entropy, and file-system timestamps remain outside
the clock abstraction and are documented as exceptions.

### JavaScript-safe 53-bit integers

`keldstone::SafeU53` and `keldstone::SafeI53` are transparent JSON-number
wrappers with checked construction and serde bounds. They emit the custom
schema formats `uint53` and `int53`; the manifest lowerer and every client
generator accept those formats. Existing 8/16/32-bit formats and schema
overrides remain valid. No automatic coercion or truncation is performed.

### Route-scoped middleware

`RouteBuilder::middleware` and `TypedRouteBuilder::middleware` attach an existing
`Middleware<S>` to one route. Route middleware runs after app/group middleware
and before input extraction, guards, and typed layers. This gives idempotency
and rate-limit middleware a safe short-circuit point without changing the
existing post-extraction `Layer` contract.

### Test-client cookie jar

The in-process client has an opt-in bounded cookie jar with host/domain, path,
secure, expiry, replacement, and deletion semantics. It is explicitly a test
subset (no public-suffix database, browser SameSite enforcement, or HttpOnly
enforcement) and remains disabled by default.

### Readiness

`Health` keeps synchronous checks and adds async checks with per-check
timeouts. Synchronous helpers never report ready while an async check is
configured because they cannot evaluate it. The `Health` handler awaits both
sets.

### Peer cancellation and outbound pinning

HTTP/2 peer `RST_STREAM` and HTTP/3 remote stream termination drop the service
future and stop the stream. Local body-limit and timeout failures remain
deliverable to the handler so existing 413/408 behavior is preserved.

With `ssrf`, the HTTP client resolves through an injectable `DnsResolver`,
validates every resolved address, and gives those exact addresses to reqwest's
connection resolver. Redirects are followed manually, revalidated per hop,
bounded, and stripped of credentials across origins when a policy is set.

## Compatibility

- New APIs are additive and opt-in; core default dependencies do not change.
- Existing clocks default to `SystemClock`; existing cookie-jar, route layers,
  and no-policy HTTP client behavior are unchanged.
- `SafeU53`/`SafeI53` and the 53-bit formats are additive; existing safe-32-bit
  contracts continue to generate.

## Consequences

- Tests for expiry, replay, scheduling, and TTL behavior can use `ManualClock`
  without sleeps.
- New routes must add contract-audit coverage; the audit harness discovers public
  router types and rejects uncovered additions.
- The in-process cookie jar is intentionally smaller than browser RFC 6265; its
  documented subset is covered by tests.
