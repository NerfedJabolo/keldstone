# ADR 0059: SAML 2.0 service provider companion

- Status: accepted; implemented for 1.1.0
- Date: 2026-12-30

## Context

Keldstone 1.0 has OIDC federation and SCIM provisioning but no SAML service
provider. SAML XML signature validation, canonicalization, and protocol
validation are high-risk surfaces and should not be implemented in the core
framework or folded into the OIDC provider abstraction.

## Decision

Add a separate opt-in companion crate, `keldstone-auth-saml`, built on
`samael` 0.1.0 with `default-features = false` and only the `sp` feature.
Production code never enables samael's `idp`, `sha1`, or `rsa-1-5` features and
never implements XMLDSig, canonicalization, or SAML parsing itself. The
dependency is pinned exactly and must remain MIT-compatible and MSRV-compatible.

The first slice supports SP-initiated Web SSO with an HTTP-Redirect AuthnRequest
and HTTP-POST SAMLResponse, signed Response and/or signed Assertion validation,
IdP metadata supplied out of band, SP metadata generation, per-organization
connections, bounded one-time pending state, assertion replay storage, and
memory plus SQLx stores. RelayState is an opaque Keldstone state token, only
the pending record ID is validated, and the SAML Response's `InResponseTo` must
match the stored AuthnRequest ID.

The crate uses samael's default signature policy, the injected Keldstone clock
for all `*_at` verification and metadata/expiry checks, certificate-validity
enforcement, and an optional requirement that assertions themselves be signed.
IdP metadata is trusted out of band; samael does not verify metadata signatures
or fetch metadata.

The first slice explicitly excludes IdP-initiated SSO, single logout, artifact
binding, ECP, encrypted assertions, SP-signed AuthnRequests, remote metadata
fetching, group/role mapping, and UI. These exclusions are documented in the
crate and the limitations guide rather than silently accepted.

## Consequences

- Core and default feature graphs do not gain SAML dependencies.
- SAML security tests use only offline fixtures and deterministic clocks.
- A real IdP integration must validate the chosen IdP's metadata/signature
  behavior, certificate lifetime handling, and any unsupported features before
  deployment.
- SAML's one new crate name affects release-order generation and crates.io's
  new-name publishing pace.
