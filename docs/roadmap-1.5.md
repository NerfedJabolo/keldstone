# Keldstone 1.5.0 release roadmap

- Status: 1.5.2 release candidate (final verification and publication pending)
  following the 1.5.1 release; the 1.5.2 patch updates all 48 Rust crates.
  `keldstone-client` remains 1.1.0 and `keldstone-node` remains
  0.3.0-experimental.0.
- Scope: the 1.4.0 audit fixes and broad safety/reliability sweep; no new
  publishable crate names
- MSRV: Rust 1.95
- Positioning: harden existing functionality and close correctness/security
  gaps without expanding the product surface

## 1.5.2 patch

- Added the effective `RequestAuthority` request extension.
- The developer panel and `DevErrorPage` now gate on the effective request
  authority, supporting loopback HTTP/2/HTTP/3 clients without a redundant
  `Host` header and preventing HTTP/1 absolute-form `Host` conflicts from
  bypassing host checks.

## 1.5.1 patch

- `keldstone generate route --path` now validates the complete route pattern
  accepted by the router, including `?`/`#`, malformed or duplicate
  parameters, and catch-all placement.
- `keldstone-mail` rejects custom `Date`, `Message-ID`, and `Received`
  headers reserved by the transport/envelope layer.

## Security and correctness

- Idempotency store keys use a versioned length-framed SHA-256 encoding and
  optional cancellation cleanup; CORS, CSRF, Accept, cookie precedence,
  multipart permissions, trusted-proxy CIDRs, and dev-error host/authority
  handling were hardened in Rust and Node.
- HTTP-client SSRF policies cover all special-purpose IPv4/IPv6 ranges and
  embedding forms; OIDC/SSO/OAuth/JWT provider discovery and JWKS egress are
  validated through pinned public-only clients with explicit development
  escapes.
- Response caching isolates credential headers and principals; mail validates
  headers/addresses/attachments and preserves custom SMTP headers; webhook
  delivery requires HTTPS by default and never follows redirects.
- Job heartbeat/lease renewal stops on cancellation and panic; error messages
  truncate on UTF-8 boundaries; unique-key dedupe is serialized on PostgreSQL
  and SQLite and compares MySQL keys as binary.
- Compression, HTTP/2/HTTP/3, static ranges, ETag validators, HEAD metadata,
  zstd decoder windows, and download/static security headers were corrected.

## Tooling and UI

- CLI route paths and client-generated Rust doc comments are injection-safe;
  deployment Dockerfiles use the real binary name; generated admin pages set
  frame/CSP headers.
- Auth, SAML, SCIM, OpenAPI, and metrics responses set appropriate cache and
  sniffing headers; auth UI prefixes are validated and escaped with a
  recommended CSP.
- Node adapter idempotency, CORS, response-cache identity, and Cache-Control
  behavior match the Rust implementation.

## Compatibility

- 48 Rust crates at 1.5.2; no new crate names. `keldstone-client` remains
  1.1.0; `keldstone-node` remains `0.3.0-experimental.0` and is published to
  the experimental npm channel after the Rust release.
- The SemVer baseline for the 1.5.2 patch is 1.5.1. Full
  `cargo-semver-checks` verification passed for all baseline-available crates;
  public additions from 1.5.0 are backward-compatible.
