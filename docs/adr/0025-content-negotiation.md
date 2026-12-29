# ADR 0025: Content negotiation helpers

- Status: Accepted
- Date: 2026-12-26
- Scope: Accept negotiation and negotiated response helpers
- Related: [ADR 0022](0022-typed-multipart-file-fields.md)

## Context

Keldstone had an `Accept-Encoding` compression decision but no general
`Accept`/`Content-Type` negotiation API. Applications commonly choose between
`application/json` and `text/html` and need q-value, wildcard, and specificity
handling without each handler reimplementing parser rules. The proposed
`qvalue` crate was not available on the registry; the zero-dependency
`negotiator` crate provides the needed preference ordering, while the
maintained `mime` crate parses and normalizes media types.

## Decisions

- Add the opt-in `negotiation` feature with `mime` and `negotiator`, included
  in `batteries`.
- Export `MediaType` (a parsed media type), `Accept` (a parsed/combined Accept
  header), and `Accepted` (the request-scoped extension).
- `Accept::best_of` evaluates q-values, wildcards, and specificity through
  `negotiator`; available order breaks ties. Absent `Accept` accepts all,
  explicit empty/invalid values accept nothing, and `q=0` excludes a type.
- `Accepted::from_request` parses all `Accept` values in wire order and the
  first valid `Content-Type`.
- Add `App::with_content_negotiation()`; it inserts `Accepted` before the route
  pipeline so typed/raw handlers and middleware can read it. It is off by
  default so the default path performs no negotiation work.
- Add `Vary: Accept` helpers with deduplication and `not_acceptable()` for a
  406 Problem Details response with Vary.
- Route-level `produces`/`consumes` declarations and automatic handler
  content-type selection remain out of scope.

## Consequences

- Handlers have a small, testable negotiation surface without per-route parser
  configuration.
- The feature is additive and opt-in; no new hand-written parser or crypto.
- The server still trusts handler selection; it does not mutate response
  `Content-Type` automatically.
