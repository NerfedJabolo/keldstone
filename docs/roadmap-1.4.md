# Keldstone 1.4.0 release roadmap

- Status: 1.4.0 released 2026-12-31 (48 Rust crates at 1.4.0;
  `keldstone-client` remains 1.1.0 on npm)
- Scope: close the 1.3.0 audit findings and add the required additive APIs
  without adding new publishable crates
- MSRV: Rust 1.95
- Positioning: make the 1.3 feature set safe and predictable in production
  after adversarial review

## Security and correctness

- `TrustedProxies` derives the forwarded scheme from the same selected hop as
  the client address and ignores spoofed proto values; mismatched XFF/XFP
  chains use the rightmost protocol.
- `ResponseCache` refuses shared caching for qualified `private`/`no-cache`,
  `no-store`, `max-age=0`, and `s-maxage=0`.
- CSRF duplicate fields/headers and invalid UTF-8 headers fail closed; Accept
  qvalues are validated; DevErrorPage honors q=0 and specificity.
- Passkey `login/start` returns a uniform generic failure for unknown and
  passkeyless accounts; passkey start responses are typed and export manifest
  v2–v6 contracts, including WebAuthn extension fields.
- SCIM attribute names and value-path filters are case-insensitive.
- OAuth pending state and passkey ceremonies use injectable clocks.
- `TraceContext::headers()` omits absent/empty tracestate; `header_pairs()`
  remains as a deprecated 1.x compatibility helper.

## CLI, scaffolding, and UI

- Reject Rust keywords, invalid derived identifiers, and generated type-name
  collisions in `keldstone new` and code generators.
- Generate monotonic migration prefixes; allow SQLx 0.9 mixed simple/reversible
  migration directories; support `generate migration --down` in stock starters.
- Treat absent optional doctor config as skipped; CRUD `get` returns 404 and
  `create` returns 201; admin responses set nosniff/no-store and the admin JS
  surfaces HTTP and network failures.
- Humanize mailer subjects and remove release-only unused-panel warnings.
- Auth UI errors reuse visible on-page status elements.

## Compatibility

- 48 Rust crates at 1.4.0; no new crate names. `keldstone-client` remains
  1.1.0 and `keldstone-node` remains `0.3.0-experimental.0`.
- The SemVer baseline is 1.3.0. Public additions (`with_clock` on OAuth/passkey
  services and `TraceContext::headers()`) are backward-compatible; the trace
  legacy helper is retained and only deprecated.
