# 0054. Opt-in outbound SSRF policy and circuit breaker

- Status: Accepted
- Date: 2026-12-28

## Decisions

- Add `ssrf` and `resilience` features to `keldstone-http-client`; default
  behavior is unchanged.
- `UrlPolicy::public_only()` rejects non-HTTP(S) schemes and every non-public
  or special-purpose IPv4/IPv6 range: unspecified/this-network, loopback,
  private, link-local, CGNAT, IETF protocol assignments, documentation,
  benchmarking, multicast, reserved/broadcast, unique-local, site-local,
  IPv4-compatible/translated, NAT64, 6to4, and Teredo. IPv4-mapped and
  well-known NAT64 forms are inspected by their embedded IPv4 address so public
  destinations in those forms remain allowed. Explicit `allow_host` and
  `allow_private` overrides exist for trusted deployments.
- With a URL policy configured, redirects are not followed automatically so a
  redirect cannot bypass the initial validation. DNS resolution is validated
  before connecting; DNS pinning/rebinding protection remains a follow-up.
- `CircuitBreakerPolicy` tracks failures per URL origin and fails fast with
  `CircuitOpen` after the configured threshold; reset time permits a new
  attempt. Retries stop when the breaker is open. The origin table is bounded
  by `max_origins` (default 4096) with expired/LRU eviction, and body-read
  failures/timeouts as well as retryable HTTP statuses count as failures.

## Boundaries

This is an opt-in application defense, not a substitute for network egress
policies. It does not validate TLS peer identity beyond reqwest defaults and
does not pin resolved addresses. Dynamic per-request DNS resolver injection and
redirect-following with revalidation remain follow-ups.
