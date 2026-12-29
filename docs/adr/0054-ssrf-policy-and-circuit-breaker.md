# 0054. Opt-in outbound SSRF policy and circuit breaker

- Status: Accepted
- Date: 2026-12-28

## Decisions

- Add `ssrf` and `resilience` features to `keldstone-http-client`; default
  behavior is unchanged.
- `UrlPolicy::public_only()` rejects non-HTTP(S) schemes and loopback, private,
  link-local, multicast, unspecified, broadcast, CGNAT, unique-local, and
  IPv4-mapped private addresses. Explicit `allow_host` and `allow_private`
  overrides exist for trusted deployments.
- With a URL policy configured, redirects are not followed automatically so a
  redirect cannot bypass the initial validation. DNS resolution is validated
  before connecting; DNS pinning/rebinding protection remains a follow-up.
- `CircuitBreakerPolicy` tracks failures per URL origin and fails fast with
  `CircuitOpen` after the configured threshold; reset time permits a new
  attempt. Retries stop when the breaker is open.

## Boundaries

This is an opt-in application defense, not a substitute for network egress
policies. It does not validate TLS peer identity beyond reqwest defaults and
does not pin resolved addresses. Dynamic per-request DNS resolver injection and
redirect-following with revalidation remain follow-ups.
