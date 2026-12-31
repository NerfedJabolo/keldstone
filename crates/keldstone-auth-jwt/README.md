# keldstone-auth-jwt

JWT, JWKS, and optional OpenID Connect ID-token verification for Keldstone.
Tokens are verified with the maintained `jsonwebtoken` crate and a static or
remote JWKS; the optional `oidc` feature uses `openidconnect` for provider
discovery and ID-token validation.

`JwtAuthentication` is middleware. On success it inserts the verified token
and a trusted `Principal` into request extensions for the authorization guards
in `keldstone`'s `authorization` feature. This crate is for verification, not for
issuing tokens or implementing an authorization server.

## Cargo features

| Feature | Adds |
| --- | --- |
| `oidc` | `OidcConfig`, `OidcVerifier`, discovery, and ID-token validation via `openidconnect`. |

There is no default feature set.

## Quick start

```rust
use keldstone::{App, Require, RequireRole};
use keldstone_auth_jwt::{JwksSource, JwtAuthentication, JwtConfig, JwtVerifier};

let verifier = JwtVerifier::new(
    JwtConfig::new(JwksSource::Remote {
        url: "https://issuer.example/.well-known/jwks.json".to_owned(),
    })
    .issuer("https://issuer.example")
    .audience("my-api"),
)?;

let mut app = App::new(())
    .layer(JwtAuthentication::new(verifier))
    .layer(Require::new(RequireRole::new("admin")));
```

Use `JwksSource::Static(jwks)` when keys are provisioned locally. Order matters:
`JwtAuthentication` must run before `Require` (or another authorizer) so the
  `Principal` exists. `App` and the guards require Keldstone's `authorization`
  feature; this crate's dependency on `keldstone` enables that feature.

With the `oidc` feature, discovery replaces a manual JWKS configuration:

```rust
use keldstone::App;
use keldstone_auth_jwt::{JwtAuthentication, OidcConfig, OidcVerifier};

let verifier = OidcVerifier::discover(
    OidcConfig::new("https://issuer.example", "my-client-id"),
)
.await?;
let mut app = App::new(()).layer(JwtAuthentication::from_verifier(verifier));
```

## Key API

- `JwtVerifier::new(JwtConfig)` validates configuration and builds a verifier;
  `JwtVerifier::verify(token)` returns `VerifiedJwt`.
- `JwtAuthentication::new(verifier)` requires Bearer authentication on every
  request; `JwtAuthentication::from_verifier(verifier)` accepts any
  `TokenVerifier`; `.optional()` allows requests without an Authorization
  header.
- `JwtConfig` configures the JWKS source, algorithm allowlist, issuer,
  audience, leeway, token/JWKS bounds, JWKS cache and refresh timing, and the
  roles/scopes claim names.
- `OidcVerifier::verify_id_token` verifies an ID token with no nonce;
  `verify_id_token_with_nonce` enforces an expected nonce.
- `VerifiedJwt` exposes the header, claims, subject, issuer, roles, scopes, and
  `principal()` for building the trusted `Principal`.

## Guarantees and limits

- The JWKS verifier accepts asymmetric algorithms only. The default allowlist
  is RS256, ES256, and EdDSA; HMAC (`HS*`) algorithms are rejected. Embedded
  `jwk` and `jku` headers are rejected, and remote JWKS URLs must use HTTPS
  and resolve to public addresses unless the test-only
  `allow_insecure_jwks_http(true)` or `allow_private_jwks_addresses(true)`
  escape hatches are set. `allow_jwks_host(...)` exempts a single development
  host. These checks are enforced against connection-time DNS resolution, and
  JWKS requests disable redirects and environment proxies.
- `exp` is required; `nbf` is validated; configured issuers and audiences are
  enforced. Tokens default to a 16 KiB maximum, and remote JWKS responses to
  512 KiB. JWKS caching defaults to a 300-second maximum, a 30-second
  unknown-`kid` refresh cooldown, and a 5-second fetch timeout.
- A missing or invalid Bearer token is rejected with a safe 401 carrying a
  `WWW-Authenticate` challenge. An unavailable JWKS is reported as 503 rather
  than silently accepting a token. Multiple Authorization headers are
  rejected. Optional mode only permits an absent header; a present but invalid
  token is still rejected.
- Roles and scopes can be arrays or strings: roles split on commas, scopes on
  whitespace. Claim names default to `roles` and `scope`.
- The `oidc` feature validates ID tokens and discovers provider metadata. It
  applies the same HTTPS/public-address policy to the issuer and every
  discovered endpoint (with `allow_insecure_http(true)`,
  `allow_private_addresses(true)`, and `allow_host(...)` as explicit
  local-development escapes) and requires the discovered issuer to match the
  configured issuer. It does not implement interactive OAuth/OIDC login or an
  authorization server;
  use `keldstone-auth-oauth` and `keldstone-auth-session` for login and sessions.
  ID tokens that carry a nonce must be checked with
  `verify_id_token_with_nonce`; `JwtAuthentication::from_verifier(oidc)`
  verifies without a nonce.
- Verification is local to the verifier. The crate does not call an
  introspection endpoint or maintain a token revocation list.

## Documentation

- [Authentication companions](../../docs/integrations.md#authentication-companions)
  and [crate capability map](../../docs/batteries.md) in the official guides.
- [Limitations and non-goals](../../docs/limitations.md).
- [Rust framework guide](../../docs/framework.md) for guards and middleware.
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-auth-password`](../keldstone-auth-password) and
  [`keldstone-authz-casbin`](../keldstone-authz-casbin) — credential checks and
  policy authorization.
- [`keldstone-auth-oauth`](../keldstone-auth-oauth),
  [`keldstone-auth-passkey`](../keldstone-auth-passkey), and
  [`keldstone-auth-session`](../keldstone-auth-session) — interactive login.
- [`keldstone`](../keldstone) — `Principal`, `Require`, `RequireRole`, and
  `RequireScope`.
