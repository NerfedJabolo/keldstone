# Keldstone 1.1.0 release roadmap

- Status: 1.1.1 released 2026-12-30 (48 Rust crates at 1.1.1;
  `keldstone-client` remains 1.1.0 on npm), following the 1.1.0 release. This
  patch covers SQLx clock parity, pool readiness grace, and route-middleware
  introspection
- Scope: correctness, production completeness, and one new companion crate
- MSRV: Rust 1.95 unless a security fix requires a documented exception
- Positioning: make the 1.0 guarantees operationally complete without expanding
  the core default dependency graph or adding speculative product crates

## 1.1.1 patch

- SQLx session and idempotency stores accept the middleware clock and use it
  for all expiry decisions.
- Pool readiness tolerates a just-returned connection before declaring
  saturation.
- Route-scoped middleware appears in route metadata, route catalogs, and
  `keldstone explain`; streaming routes preserve it.

## Correctness foundations

- Deterministic clock injection across sessions, idempotency, response caching,
  jobs scheduling, signed storage URLs, and other stateful public services.
- `SafeU53`/`SafeI53` and the `uint53`/`int53` contract formats, carried through
  manifests, OpenAPI/AsyncAPI, and Rust, Python, and TypeScript client
  generation.
- A recurring contract-safety sweep that discovers public routers and checks
  route catalogs, full manifests, OpenAPI, AsyncAPI, and generated clients.
- Route-scoped middleware that runs before input extraction.
- Optional cookie-jar mode for the in-process test client.
- Asynchronous health/readiness checks with bounded timeouts and cancellation.

## Production completeness

- HTTP/2 and HTTP/3 peer-cancellation propagation while preserving local
  timeout/body-limit rejection paths; HTTP/3 cancellation is observed while a
  streaming request body is being pumped, and existing trailer support remains
  covered.
- Outbound DNS pinning, connection-time policy revalidation, bounded manual
  redirects, scheme-downgrade protection, and cross-origin credential stripping.
- Shared Redis login-lockout storage; an opt-in Redis cache singleflight
  coordinator with lease fencing; lease ownership checks (`is_current`) and
  fail-closed backend operations; and queue-level job concurrency/rate controls.
  Redis Cluster/Sentinel discovery remains unsupported.
- Opt-in SQLx query spans with safe default fields and redaction guidance, plus
  pool readiness/saturation helpers.

## New companion crate

The new publishable crate is **`keldstone-auth-saml`**, built on the pinned
MIT-licensed `samael` 0.1.0 (`sp` feature only; no SHA-1 or RSA-1.5 features).
It provides SP-initiated SAML Web SSO, per-organization connection
administration, one-time RelayState/request correlation, atomic assertion
replay protection, IdP metadata import, SP metadata generation, memory and SQLx
stores, audit hooks, and offline security tests.

The first slice intentionally excludes IdP-initiated SSO, single logout,
artifact binding, ECP, encrypted assertion decryption, SP-signed AuthnRequests,
remote metadata fetching, group/role mapping, and UI. Production verification
uses samael's default signature policy, the injected Keldstone clock, signed
assertion/response validation, optional `require-assertions-signed`
enforcement, certificate-validity enforcement, and explicit documentation that
IdP metadata is trusted out of band. IdP and ACS endpoints must be HTTPS except
for loopback development hosts.

## Verification

- The existing release gate remains mandatory: formatting, all-feature tests,
  clippy with warnings denied, MSRV, cargo-deny, package manifests, SemVer
  against 1.0.1, starter smoke tests, SQLx driver checks, protocol conformance,
  and rustdoc.
- New targeted gates cover contract safety, deterministic clocks, HTTP/2 and
  HTTP/3 cancellation, SSRF pinning/redirects, multi-instance claims, SAML
  security vectors, SQLx span redaction, and generated-client integer formats.
- The contract-safety sweep lives in the nonpublished `keldstone-docs-examples`
  crate. It discovers public `*Router` types and checks route catalogs, manifest
  v6, OpenAPI, AsyncAPI, and client generation against a checked-in route
  inventory. Known gaps are recorded in its registry: passkey routes using
  `serde_json::Value` fail manifest lowering; OAuth and SSO start/callback
  routes and SAML start/ACS/metadata routes return untyped `Response` values
  and produce no manifest operations; SCIM routes are raw handlers.
- Deterministic clocks cover the services listed above; internal monotonic and
  protocol timers, entropy, file-system timestamps, and the documented
  system-clock exceptions remain.
- Dedicated-host performance certification is explicitly excluded from this
  release.

## Deferred to later releases

- Additional new crates: secrets-manager adapters, message-broker job backends,
  SMS/push notification channels, search, OIDC provider, workflow/saga, and
  additional authorization or LDAP adapters.
- Node adapter 1.0, Go/Java/C# clients, WASM execution, and durable workflows.
- Standalone developer-panel hosting.
