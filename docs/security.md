# Security and operations checklist

This is the consolidated deployment checklist for Keldstone's Rust server side.
It collects the defaults, the opt-in controls, and the known operational
boundaries that are otherwise spread across the [framework guide](framework.md),
[integrations](integrations.md), [deployment guide](deployment.md), and
[limitations](limitations.md). Concrete provider code is in the [provider
recipes](providers.md); feature composition is in the [compatibility
matrix](compatibility.md).

Where the resulting auth, API-key, organization-context, and tenant layers
belong is covered by
[middleware ordering and placement](middleware-ordering.md); use
[which crate do I use?](which-crate.md) for crate selection.

Vulnerability reports must not be filed as public issues. Follow the
[security policy](../SECURITY.md) for private reporting, supported versions,
scope, and response expectations. The [stability policy](stability.md)
describes the compatibility and security-fix support window.

The default `keldstone` build speaks plain HTTP/1.1 and installs no security
middleware. A compiled feature is not an active control. Unless a control is
listed as a default below, treat it as opt-in and verify that it is actually
mounted.

## Defaults at a glance

| Control | Default state | How it is enabled or changed |
| --- | --- | --- |
| Transport | Cleartext HTTP/1.1; no TLS, HTTP/2, or HTTP/3 | `tls`/`http2`/`http3` features plus `TlsConfig`/`TransportConfig`; [framework transport](framework.md#tls-transport) |
| Security headers and CSP | No security headers are added | `security` feature plus `SecurityHeaders::new()`; [framework](framework.md#security-headers-and-trusted-proxies) |
| Trusted proxies | Forwarded headers are ignored | `security` plus `TrustedProxies` or `TrustedProxies::loopback()` |
| CORS | No CORS policy | `with_cors(CorsConfig::new(...))`; [framework](framework.md#built-in-application-layers) |
| Cookies and sessions | No cookie/session middleware | `cookies`/`sessions` features plus `CookieManager`/`Sessions` |
| CSRF and flash | Off | `csrf`/`flash` features plus middleware; requires `Sessions` outside |
| Authentication | No auth routes or store | Auth companion crates, stores, and routers mounted explicitly |
| Rate limiting | Off | `rate-limit` feature plus `RateLimit`; memory or custom store |
| Request body/header limits and handler timeout | On: 1 MiB body, 32 KiB headers/100 fields, 30 s handler timeout, plus engine timeouts | `ServerConfig` and `App::with_handler_timeout`; [defaults](#rate-limits-request-limits-and-resource-defaults) |
| Request-limit middleware | Off | `request-limits` feature plus `ConcurrencyLimit`, `BodyLimit`, `Timeout` |
| Idempotency and response cache | Off | Features plus middleware; custom Redis stores for replicas |
| Audit log | Off | `keldstone-audit` and auth/API-key/org hooks |
| SSRF and circuit breaker | Off | `ssrf`/`resilience` features plus `UrlPolicy`/`CircuitBreakerPolicy`. A policy validates and pins resolved addresses, revalidates redirects, and disables environment proxies. Outbound customer webhooks default to public-only URLs, require HTTPS for non-loopback destinations unless explicitly opted out, and never follow redirects. |
| Dev error pages | Off, even when `dev-errors` is compiled | Explicit `with_dev_error_page` call; keep loopback-only |
| OTLP telemetry | Off | `keldstone-telemetry` features plus `Telemetry::init` and an endpoint |
| Panel | Not present unless mounted | `keldstone-panel`; loopback-only by default |
| Migrations | Not run automatically | SQLx migrator as a deploy step |

## Transport, TLS, ACME, HTTP/2, and HTTP/3

- **TLS is opt-in.** Enable `tls` and bind with `TransportConfig`/`TlsConfig`.
  `from_pem`/`from_pem_files` is the normal path. Use
  `from_pem_with_client_ca`/`from_reloader_with_client_ca` for the convenience
  mTLS policy, or `from_rustls` for a complete custom rustls policy. TLS 1.2
  and 1.3 are supported; TLS 1.0/1.1 are not. See [TLS
  transport](framework.md#tls-transport).
- **Certificate rotation:** `CertificateReloader` swaps a parsed certificate
  atomically for new TCP/TLS, HTTP/2, and HTTP/3 connections. Established
  connections keep their handshake certificate. File watching and automatic
  OCSP fetching are not included; schedule reloads and attach OCSP responses
  from deployment tooling. Never log private keys.
- **ACME is separate and experimental.** `keldstone-acme` provides HTTP-01
  provisioning into a `CertificateReloader`. It requires an application-served
  HTTP-01 challenge route on port 80, explicit terms acceptance, and
  application-owned account/certificate persistence and renewal scheduling.
  Wildcards are rejected. Use the staging directory for testing; inspect the
  provider's rate limits. See [ACME](integrations.md#acme-certificates).
- **HTTP/2:** With TLS, ALPN prefers `h2` and falls back to HTTP/1.1. Clear
  `http2` is prior-knowledge h2c only; there is no HTTP/1.1 Upgrade or protocol
  sniffing. Do not expose an h2c listener to internet clients that expect
  plaintext HTTP/1.1. See [HTTP/2 transport](framework.md#http2-transport).
- **HTTP/3:** Requires TLS 1.3, UDP on the same port, and the `http3` feature.
  QUIC 0-RTT is off by default; enabling it allows only `GET`/`HEAD`/`OPTIONS`
  early. WebTransport, HTTP/3 extended CONNECT, server push, and informational
  responses are not implemented. Expose both TCP and UDP and publish `Alt-Svc`
  deliberately (the `AltSvc` middleware is passive). See [HTTP/3
  transport](framework.md#http3-transport) and [HTTP/3
  deployment](deployment.md#http3-and-quic).
- **Topology:** terminating TLS at a trusted proxy means the Keldstone process can
  stay plain HTTP on a private listener, but forwarded headers must only be
  honored from that proxy (next section). Direct TLS needs the `tls` feature and
  a certificate source. HSTS is emitted only for HTTPS or a trusted forwarded
  `https` scheme.

## Reverse proxies and forwarded headers

- `TrustedProxies` trusts only exact peer IPs or explicitly configured CIDRs
  (`TrustedProxies::new`, `::loopback`, `::cidr`, `::parse_cidr`). Do not trust
  all peers. If the immediate peer is not trusted, forwarded headers are
  ignored. IPv4-mapped IPv6 peers (`::ffff:a.b.c.d`) are normalized to their
  IPv4 form for trust checks and selected client addresses, so dual-stack
  listeners behave like IPv4 listeners rather than silently ignoring headers.
  IPv4-mapped IPv6 CIDR entries at least as specific as `/96` are converted to
  their IPv4 network, so `::ffff:127.0.0.0/104` also trusts raw `127.0.0.1`
  peers. Broader IPv6 CIDRs are ambiguous and stay IPv6-only; add the matching
  IPv4 networks explicitly.
- RFC 7239 `Forwarded` is preferred; malformed `Forwarded` chains fail closed.
  `X-Forwarded-For`/`X-Forwarded-Proto` are the legacy fallback when `Forwarded`
  is absent. The client address and scheme follow the same right-to-left trust
  selection; when `X-Forwarded-For` and `X-Forwarded-Proto` lengths differ, the
  rightmost protocol is used. A spoofed proto cannot override the hop selected
  for the client. Parsed values become `ClientIp` and
  `ForwardedScheme` extensions. Rate limiting uses the resolved client IP, and
  HSTS depends on the resolved scheme, so bad proxy configuration changes
  security decisions.
- Configure the reverse proxy to overwrite, not append untrusted client values
  for the headers it is responsible for. Do not reach the application directly
  from an untrusted network when it trusts a proxy.
- The panel's loopback check sees the immediate peer. A local reverse proxy can
  make remote traffic appear local. Do not expose the panel through an
  untrusted proxy; use `allow_remote` only with an explicit authorizer or
  application middleware. Loopback mode also requires a loopback host name to
  resist DNS rebinding; same-origin checks alone are not sufficient when the
  panel is reachable on loopback. The panel host gate uses the effective
  request authority (HTTP/2 or HTTP/3 `:authority`, HTTP/1 absolute-form target
  authority, or the validated `Host` header), so it follows the same host
  decision as the router. See
  [panel access control](panel.md#access-control).
- The `dev-errors` page applies the same loopback peer and host gate and has
  the same reverse-proxy caveat. Its host gate reads the `Host` header and
  falls back to the request authority when `Host` is absent, so HTTP/2 and
  HTTP/3 requests are covered. Do not expose it through an untrusted proxy; use
  `allow_remote()` only deliberately and pin host names with
  `allowed_hosts(...)` when remote diagnostics are needed.
- Reverse-proxy examples and the TLS boundary are in [deployment](deployment.md#reverse-proxy-and-tls-boundaries).
  When terminating TLS at the proxy, set `TrustedProxies` and decide whether
  `SecurityHeaders` should emit HSTS; when using direct TLS, the app sees HTTPS
  itself.

## Cookies, sessions, CSRF, and trusted origins

**Cookies and keys.** `CookieManager` has no key until you add one. Signed
cookies need `with_signing_key`; private cookies need a separate
`with_private_key` and can accept `with_previous_private_key` during rotation.
Use keys from your secret manager, never from source or logs. The cookie crate's
`Key` is 64 bytes; the framework examples use `Key::from(&[..])`. See [cookies
and sessions](framework.md#cookies-and-sessions). Duplicate cookie names resolve
to the first occurrence, matching the browser's most-specific-path-first
ordering; later duplicates are ignored for the jar, signed cookies, and
sessions. Cookie ordering alone does not prevent cookie tossing from sibling
domains, so keep session and auth cookies narrowly scoped and prefer `__Host-`
or `__Secure-` prefixes where the deployment allows them.

**Sessions.** Server-side sessions use a signed session-id cookie. Defaults when
`Sessions` is installed are `Secure`, `HttpOnly`, `SameSite=Lax`, path `/`, and
a 24-hour absolute TTL; sliding expiry is off. Over plain local HTTP you must
deliberately opt out of `Secure` for development. Set the session signing key
  from the same secret-management path and rotate with `previous_key`. The
  bundled in-memory store is bounded but single-process; use `keldstone-redis` or
  a SQLx store for multiple replicas, and protect those stores because session
  contents can hold application state. See [shared state](deployment.md#shared-state).

- Regenerate the session after login, logout, or a privilege change.
  `keldstone-auth-session` does this in its login/session flow; custom login code
  should call `Session::regenerate()` explicitly. Logout-everywhere and
  remember-me depend on the auth stores and session index, so keep their
  cleanup and expiry working.
- Session cookies are independent of application session data. Never put
  passwords, token plaintext, or provider credentials in session values.
- `AuthConfig::secure_cookies` defaults to true. The auth default also enables
  self-service registration, does not require email verification by default,
  allows verified external registration, and does not auto-link an existing
  verified email. Review those settings for your product and set `public_url`
  for email links. See [session accounts](integrations.md#session-accounts-and-email-flows).
- Generated starters are local-development examples, not production
  configuration. Generated auth wiring reads `KELDSTONE_SESSION_KEY` (with a
  debug-only development fallback), uses the in-memory session store, enables
  secure cookies automatically in release builds, and reads its public URL
  from `KELDSTONE_PUBLIC_URL`. Set a random key of at least 64 bytes and move to
  a shared session store before exposing it. The generated auth routes use
  JSON requests and the default SameSite session cookies; applications that add
  browser form mutations must mount `Csrf` or provide equivalent same-origin
  protections.

**CSRF.** Cookie authentication needs CSRF protection. Enable `csrf` and mount
`Sessions` outside `Csrf`. Safe methods (`GET`, `HEAD`, `OPTIONS`, `TRACE`)
create/expose a session token. Unsafe methods require the token in the
`x-csrf-token` header or, only when configured, in a buffered URL-encoded form
field. Multipart, streaming, oversized, or non-form bodies still require the
header. The comparison is constant-time. Duplicate CSRF form fields or header
lines and invalid UTF-8 token values fail closed. A missing session returns a
safe server error; an invalid token returns 403 Problem Details. Do not put
CSRF tokens in URLs or logs. Cookie-authenticated WebSocket routes need an
explicit `Origin` check because the handshake is a safe GET. See
[cookies and sessions](framework.md#cookies-and-sessions).

**CORS and trusted origins.** CORS is a browser read policy, not authentication
or CSRF protection. Configure exact origins; credentials are only safe for
origins you actually trust. The wildcard policy cannot grant credentials:
`permissive().allow_credentials(true)` emits no CORS grant headers, and
`Origin: null` is rejected whenever credentials are enabled, even if it is
listed. Use an exact allowlist for credentialed browser access. Handlers still
need authentication, authorization, CSRF, and tenant checks. OAuth redirect
URIs and passkey RP origins are separate allowlists and must match exactly. The
panel's browser tester is constrained to the panel's origin.

## Security headers and CSP

- `SecurityHeaders::new()` defaults to a restrictive CSP
  (`default-src 'none'; frame-ancestors 'none'; base-uri 'self'`), HSTS
  (`max-age=31536000; includeSubDomains`, HTTPS only), `X-Content-Type-Options:
  nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`,
  `Permissions-Policy: camera=(), microphone=(), geolocation=()` and
  `Cross-Origin-Opener-Policy: same-origin`. Builders replace or disable
  individual policies. The layer itself is opt-in. See [security headers](framework.md#security-headers-and-trusted-proxies).
- No compromise on HSTS: it is sent only when the scheme is HTTPS, either
  directly or from a trusted `Forwarded`/`X-Forwarded-Proto` header. Verify that
  the proxy's scheme signal is trustworthy. The default `includeSubDomains` can
  affect sibling subdomains; review it before rollout.
- The default CSP will block embedded or third-party application UI that needs
  inline scripts, external assets, or additional connect sources. Choose the
  policy for each page and, where applicable, use nonces or Subresource
  Integrity. Do not widen the CSP globally to make one docs or dev view work.
- The built-in OpenAPI docs viewer or external Scalar/ReDoc/Swagger UI presets
  may need CSP allowances for their scripts and fetches. The presets load
  upstream assets and do not configure CSP themselves. See [OpenAPI
  limitations](limitations.md#rust-framework).
- The developer panel sets its own same-origin CSP and needs
  `RECOMMENDED_CSP` when application `SecurityHeaders` runs after it. Mount the
  panel after application routes and keep it loopback-only. See [panel
  CSP](panel.md#content-security-policy).
- The embedded auth UI validates its page, OAuth, and passkey prefixes as
  root-relative URL paths and escapes the prefix and configuration it
  interpolates into HTML and its inline script. Its responses carry
  `no-store`, `nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy:
  no-referrer`, and a CSP that allows that inline script. Applications that
  layer `SecurityHeaders` after the UI must configure
  `keldstone_auth_ui::RECOMMENDED_CSP` (or an equivalent policy) because the
  default `default-src 'none'` policy blocks it.
- Sensitive auth-session, SAML, and SCIM JSON responses, including their error
  resources, are sent with `Cache-Control: no-store`, `Pragma: no-cache`, and
  `X-Content-Type-Options: nosniff` by the built-in routers. The OpenAPI
  JSON/docs handlers and the Prometheus metrics handler are also `no-store`
  with `nosniff`.
- `dev-errors` is a response stage, not an internet-facing debug console. If
  you enable it, use it only for loopback development; it is loopback-first,
  requires a loopback host name (`Host`, or the request authority when `Host`
  is absent) in loopback mode, and omits request bodies, secrets, and stack
  traces, but it is still diagnostic code. A local reverse proxy can make
  remote traffic look loopback, so do not expose the page through an untrusted
  proxy. HTML responses are `no-store` with
  `X-Content-Type-Options: nosniff`. Keep it off by default.

## Authentication and identity

### Local accounts, sessions, and lockout

- `keldstone-auth-session` provides registration, password login, verification,
  reset, magic links, remember-me, and logout-everywhere over server-side
  sessions. Mount `CookieManager`, `Sessions`, `AuthLayer`, and `AuthRouter` in
  the documented order. Keep `with_login_throttle` enabled for password login
  and use a shared lockout store when replicas must agree; `keldstone-redis`
  provides `RedisLoginLockoutStore` behind its `auth-lockout` feature. Lockout
  is per-account, not per-IP, and shared lockout writes are last-write-wins
  under concurrent failures. Pair it with edge/IP rate limiting.
- Locked and unknown accounts deliberately return the same safe 429/Problem
  Details shape with `Retry-After`; do not add account-existence differences
  around it. Auth stores persist verification, reset, magic-link, and
  remember-me token hashes where applicable; the plaintext tokens must never
  be logged.
- Argon2id is the password hashing primitive (`keldstone-auth-password`), with
  PHC strings and blocking-pool async helpers. Use its defaults and do not
  weaken parameters to make tests faster.
- Step-up is opt-in per sensitive route. `AuthService::mark_step_up` records a
  recent re-authentication marker and `StepUpGuard` requires it; the default
  TTL is ten minutes. The built-in `POST /auth/step-up` route verifies the
  current password. Passwordless accounts can use the additive email step-up
  routes (`/auth/step-up/magic-link` and `/auth/step-up/magic-link/consume`);
  tokens are single-use, session/user-bound, and share the normal magic-link
  token store with a reserved internal prefix. Applications that directly call
  `AuthStore::consume_token` with `TokenPurpose::MagicLink` must reject the
  step-up prefix or use the built-in consume path.
- Enable `audit` on auth/API-key/org crates where available. Never put
  passwords, tokens, cookies, auth headers, or bodies in audit metadata.

### OAuth/OIDC, JWT, and passkeys

- **OAuth/OIDC login (`keldstone-auth-oauth`)** uses authorization-code + PKCE.
  Pending state is in a bounded in-process store (10-minute default). Multi-node
  deployments must share that state or route the start and callback to the same
  replica. `AuthService::external_login` does not silently link an existing
  unverified email; keep auto-link disabled unless you have a deliberate
  verified-identity policy. Use exact redirect URIs and HTTPS endpoints.
  Provider endpoints and discovered metadata must resolve to public addresses
  by default; use the explicit `allow_provider_host(...)`,
  `allow_private_provider_addresses(true)`, and
  `allow_insecure_provider_http(true)` escapes only for a local development
  IdP. See
  [OAuth and passkeys](integrations.md#oauthoidc-and-passkeys).
- **JWT/JWKS (`keldstone-auth-jwt`)** defaults to asymmetric RS256/ES256/EdDSA,
  rejects embedded `jwk`/`jku` headers, requires HTTPS for remote JWKS unless
  explicitly overridden for tests, rejects non-public JWKS and OIDC
  issuer/metadata addresses unless a narrow test escape is enabled, and bounds
  token/JWKS size. Set issuer, audience, and the algorithm allowlist explicitly
  for your provider; do not
  enable a shared-secret algorithm for a public-key deployment. Configure JWKS
  cache/refresh and accept only keys for the intended issuer/audience. The
  optional `oidc` feature validates ID tokens; it is not an authorization
  server. See [authentication companions](integrations.md#authentication-companions).
- **Passkeys (`keldstone-auth-passkey`)** use `webauthn-rs` ceremonies with
  application-owned credential storage. Set the exact RP ID and origin, store
  pending ceremony state server-side with a TTL, and update counters through
  your `PasskeyStore`. `MemoryPasskeyStore` is for tests; never auto-link a
  passkey to an unverified email. Browser WebAuthn flows are manual/operator
  verified rather than CI-browser-tested. `/auth/passkeys/login/start` returns
  the same generic 401 for unknown and passkeyless accounts; accounts with a
  registered passkey still receive a challenge, so rate-limit and monitor the
  endpoint if hiding passkey-enabled accounts matters. The unknown and
  passkeyless paths also differ in lookup work, so rate-limit the endpoint if
  timing is in your threat model.

### API keys, TOTP, and step-up details

- **API keys/PATs (`keldstone-auth-api-key`)** use `rk_<id>.<secret>` tokens and
  persist only a SHA-256 digest of the secret. Return the raw key once, show
  only key IDs thereafter, and check scopes with `ScopeGuard`. `ApiKeyLayer`
  accepts the key by header or bearer. Enabling `audit` records issue/revoke
  and rejected-auth events without key material. There is no admin issuance UI.
  See [API keys and audit](integrations.md#api-keys-and-audit).
- **TOTP (`keldstone-auth-totp`)** encrypts secrets with AES-256-GCM using a
  caller-managed 32-byte key, prevents replay, and hashes single-use recovery
  codes. A key ring supports key IDs, activation and rotation; keep old keys as
  decrypt-only until every enrollment is rewrapped, and never retire a key with
  unrepaired records. Plaintext secrets, provisioning URIs, recovery codes, and
  key material must never be logged. Callers must authorize enrollment changes
  and rate-limit verification/recovery attempts with your own policy. See [TOTP and
  webhooks](integrations.md#b2b-authentication-and-reliable-webhooks).
- **Enterprise SSO (`keldstone-auth-sso`)** stores encrypted OIDC client secrets
  and hashed pending-state values, verifies ID-token issuer/audience/nonce/
  signature, and accepts only provider-verified email domains. Use a shared
  SQLx store and the same 32-byte cipher key across replicas. Admin-configured
  issuer URLs are fetched server-side. The default provider enforces HTTPS and
  a public-address policy on the issuer, discovered endpoints, and remote JWKS,
  including connection-time DNS validation; use
  `ConfiguredOpenIdConnectProvider::allow_host(...)` rather than broad
  private-address access for a local development IdP. Connection validation
  also rejects non-public IP-literal issuer hosts. Never log authorization
  URLs, which can contain state.
- **SAML SSO (`keldstone-auth-saml`)** supports per-organization SP-initiated
  Web SSO only. IdP metadata is supplied out of band through the authenticated
  admin API and is parsed but never fetched or signature-verified; treat it as
  trusted configuration. Login uses one-time hashed RelayState pending state
  and atomic assertion-id replay protection, validates signed Response and/or
  Assertion with the injected clock, and rejects unsolicited or IdP-initiated
  responses. Use a shared SQLx store and synchronized clocks across replicas,
  require HTTPS IdP/ACS URLs except for loopback development hosts, and rate
  limit the public start/ACS endpoints. The crate does not provide SLO,
  artifact/ECP bindings, encrypted assertions, SP-signed AuthnRequests,
  metadata-signature verification, group/role mapping, or UI; see [SAML Web
  SSO](integrations.md#saml-web-sso).
- **SCIM (`keldstone-scim`)** stores only SHA-256 token digests and scopes tokens
  per organization. Issue and revoke tokens through the authenticated admin
  API, protect that route with your CSRF/policy layer, and never log raw
  tokens. SCIM can grant admin/member roles but never ownership; owner
  memberships are preserved, and deactivation/delete revokes sessions.
- **Registration/enrollment endpoints** need rate limits and authenticated
  authorization even when the library validates the proof. Do not rely on the
  proof alone to prevent abuse.

### Tenant, organization, and RLS authorization

- Authorization starts with a verified `Principal` and `Require`/role/scope
  guards. JWT or API-key middleware must run before the guard; an unverified
  principal produces 401, an allowed-but-insufficient one produces 403.
- `keldstone-orgs` treats browser-supplied organization IDs as candidates only
  and re-checks membership and role server-side. Invitations are hashed,
  expiring, single-use tokens. Last-owner checks are service-level snapshots;
  coordinate concurrent membership changes in the application or database.
  Rename requires owner/admin membership, deletion requires an owner and
  cleans up only the organization tables owned by `keldstone-orgs`, and ownership
  transfer demotes the current owner to admin while promoting an existing member
  in one transactional conditional update. Applications using
  `keldstone-auth-sso`, `keldstone-auth-saml`, or `keldstone-scim` must remove
  that organization-scoped state and register an `OrganizationDeletionGuard` so
  deletion fails closed while active connections, tokens, or mappings remain.
- `keldstone-tenancy` resolves tenant context from a header, path, subdomain, or
  principal claim. Resolution is not authorization: authenticate the caller
  and verify that the principal belongs to the tenant. For PostgreSQL RLS, the
  helpers in `keldstone-sqlx` (`begin_tenant_transaction`) set
  `app.tenant_id` transaction-locally via `set_config(..., true)`. The
  application must enable fail-closed RLS policies and use the helper for every
  tenant-scoped query. Do not use session-global settings, and do not expose a
  tenant header as an authorization bypass. SQLite/MySQL have no equivalent RLS
  helper; enforce scope in queries and tests.
- Test cross-tenant reads/writes, role changes, invitation replay, and last-owner
  races. See the [multi-tenant SaaS recipe](recipes.md#multi-tenant-saas) and
  [tenant/RLS helpers](integrations.md#wave-one-production-foundations).

## Secrets, keys, redaction, and audit

- Configuration secrets use `keldstone-config::SecretString`, whose `Debug` and
  `Display` output is redacted. Resolve `${secret:name}` placeholders through
  `EnvSecrets`, `FileSecrets`, `StaticSecrets`, or a `SecretChain`; failed
  lookups name only the secret, never its value. Call `expose_secret()` only at
  the point of use and do not log the returned value. `ConfigHandle` keeps the
  last good value when reload fails. See [configuration layer](integrations.md#wave-one-production-foundations).
- Never log or audit tokens, passwords, cookies, authorization headers, message
  bodies, OAuth codes/state, TOTP secrets, provisioning URIs, recovery codes,
  webhook signing secrets, or provider credentials. This applies to application
  logs, audit metadata, tracing spans, panics, and error responses. The framework
  types deliberately redact or map these to safe errors; preserve that
  discipline in application code.
- Credentials at rest: password hashes and auth tokens are hashed by the auth
  stores; API-key secrets are SHA-256 digests; TOTP secrets are encrypted with
  the caller key. Customer-webhook signing secrets are stored raw by default
  and can be encrypted with the optional AES-256-GCM key-ring layer; keep the
  key ring out of the database and back up both separately. `Debug` output is
  redacted. Redis and SQL stores holding sessions,
  idempotency records, webhook payloads, or audit events need the same access
  and backup controls as application data.
- Key rotation: use `Sessions::previous_key` and
  `CookieManager::with_previous_private_key` for cookie/session transitions;
  TLS certificates rotate through `CertificateReloader`; customer webhooks
  dual-sign during `secret_grace`; JWT key rotation relies on JWKS refresh.
  TOTP has no rotation API. Keep old and new keys in the secret manager until
  rollback windows close.
- Audit events are append-oriented and application-supplied. Record actor,
  action, target, and safe outcome identifiers, not request bodies or secrets.
  The memory sink is bounded and in-process; use the SQLx sink and your own
  retention/exposure policy for durable audit history. See [API keys and
  audit](integrations.md#api-keys-and-audit).

## Jobs, idempotency, webhooks, and signing

- **Durable jobs are at-least-once.** Workers claim with leases/heartbeats,
  retry with backoff, isolate panics, and drain on shutdown. A crashed worker's
  lease expires and the job may run again, so handlers must be idempotent and
  use a durable dedupe key where effects are not naturally idempotent. Do not
  implement side effects only in the HTTP request path when they must survive a
  crash; use jobs or the transactional outbox. Queue concurrency and rate limits
  are claim-time policy shared through backend state, not durable per-worker
  configuration: every worker that consumes a queue must configure the same
  limits, and Redis does not count pre-existing running jobs toward queue
  concurrency until they finish or expire.
- **Outbox:** enqueue in the business SQL transaction (SQL backends), commit
  together, and deduplicate consumer work by `event_id`. Redis enqueue is not
  coordinated with a SQL transaction. There is no second relay or workflow
  engine. See [background jobs](integrations.md#background-jobs-and-scheduling)
  and [lifecycle/outbox](integrations.md#lifecycle-and-outbox).
- **Idempotency middleware:** `Idempotency-Key` prevents duplicate buffered
  requests. It requires a key for its configured methods (POST/PATCH by
  default), fingerprints the request, scopes by principal or
  `IdempotencyScope`, rejects mismatched reuse, and returns 503 when the store
  is unavailable. It refuses streaming requests and oversized responses.
  Store keys are a versioned SHA-256 of namespace, scope, and key, so delimiter
  characters cannot alias another scope or key; records written with earlier
  colon-delimited keys are not replayed and expire under their original TTL.
A dropped request leaves its pending claim locked until `in_progress_ttl`
by default. `abort_on_cancel(true)` opts into best-effort asynchronous
release on the current Tokio runtime; the deadline check and asynchronous
abort are not atomic, so enable it only when handlers stop work when their
future is cancelled and a rare cleanup race after lease expiry is acceptable.
Use the shared Redis store when replicas
  must agree, and retain keys for the client's retry window. See
  [idempotency behavior](limitations.md#rust-framework).
- **Response caching:** `ResponseCache` does not store responses marked
  `private` (including qualified `private="..."`), `no-store`, `no-cache`
  (including qualified forms), `max-age=0`, or `s-maxage=0`; directive names
  and quoted values are parsed explicitly. Request-side bypass directives follow
  the same rules. Credential headers (`Authorization`, `Cookie`,
  `Proxy-Authorization`, `x-api-key`, plus headers added with
  `ResponseCacheConfig::credential_headers`) and a verified `Principal` bypass
  the cache by default. `cache_authenticated(true)` includes those credentials
  and the serialized principal in the cache key, so different API keys,
  cookies, or principals never share an entry. Register authentication
  middleware before `ResponseCache` so the cache sees the `Principal`; a
  principal inserted by a downstream layer is not visible at cache lookup. The
  cache key prefix is `keldstone-response-cache-v2:`; entries written by
  earlier releases are not read and expire under their original TTL.
- **Outbound customer webhooks:** deliveries are jobs and therefore
  at-least-once; retries end in dead-letter and auto-disable after configured
  consecutive failures. Each delivery signs `{timestamp}.{body}` with
  HMAC-SHA256 (`x-keldstone-timestamp`/`x-keldstone-signature`, plus key IDs);
  rotation can dual-sign with the previous secret. Keep both verification keys
  during the grace period, and make receiver processing idempotent. Delivery
  records retain payloads, so manage access/retention. Re-check the endpoint's
  public URL policy whenever a customer supplies a URL. Public and other
  non-loopback endpoint URLs must use HTTPS; loopback HTTP is allowed by the
  scheme rule but still needs the URL policy to permit the host, and plaintext
  public HTTP requires `WebhookDispatcher::allow_insecure_http(true)`. The scheme
  rule is checked on creation, update, redelivery, and again immediately
  before a delivery is sent. Deliveries never follow redirects, so a
  customer-controlled 3xx cannot move a signed payload to another origin or
  downgrade HTTPS to HTTP.
- **Inbound webhooks:** `keldstone-webhook` verifies HMAC-SHA256; configured
  timestamp mode defaults to a five-minute skew window, and its replay cache is
  in-process and bounded (4,096 entries by default). In a multi-instance
  deployment, replay protection is per process; add shared deduplication for
  critical sender retries. Accept `sha256=<hex>` or bare hex as documented and
  reject missing/invalid timestamps. See [reliable
  webhooks](integrations.md#b2b-authentication-and-reliable-webhooks).

## Outbound HTTP, SSRF, and circuit breaking

- `keldstone-http-client` is explicit and buffered-first. Enable `ssrf` and
  configure `UrlPolicy::public_only()` or an explicit host allowlist before
  requesting user-supplied URLs. The policy blocks loopback/private/link-local
  and metadata destinations, resolves hostnames through the injectable
  `DnsResolver`, validates every answer, and pins those exact addresses into the
  connection resolver. Redirects are followed manually, bounded, and
  revalidated per hop; `https`-to-`http` downgrades are rejected, standard
  credential headers are stripped on cross-origin redirects, and environment or
  system proxies are disabled while a policy is active. `allow_host` and
  `allow_private` also exempt connection-time checks, so keep them narrow. The
  policy is not an egress firewall, the injected resolver is trusted, and
  custom credential headers (for example `x-api-key`) remain your
  responsibility across origins. Clients without a policy keep reqwest's normal
  redirect, DNS, and proxy behavior.
- Identity-provider fetches use the stricter
  `keldstone_http_client::egress::NetworkPolicy`: HTTPS by default, public
  address pinning, no redirects or proxies, no embedded credentials/fragments,
  and an explicit host allowlist for local development. JWT/JWKS, OAuth, and
  SSO share this module and its address-classification table with `UrlPolicy`,
  so the special-purpose range policy has one implementation.
- Retries are off by default; when enabled they apply only to idempotent
  methods or explicitly marked requests, with bounded attempts/backoff and
  `Retry-After` handling. Response body reads count toward retry and breaker
  decisions; body-read timeouts are reported as `Timeout`. Do not retry
  side-effecting requests by accident.
- The `resilience` circuit breaker is opt-in and per origin. It is not enabled
  by default for general clients, and customer webhooks always configure their
  client without a circuit breaker. Its origin table is bounded by
  `CircuitBreakerPolicy::max_origins` (default 4096) and evicts expired or
  least-recently-seen entries. Bounded response bodies and timeouts are still
  required for untrusted destinations.
- Never send secrets to a URL controlled by a customer or untrusted party
  without signature/allowlist review. See [outbound HTTP
  client](integrations.md#outbound-http-client).

## Rate limits, request limits, and resource defaults

**Default engine limits** (see `ServerConfig` and [request limits](framework.md#request-limits)):

| Limit | Default |
| --- | --- |
| Request line | 8 KiB |
| Header section / header count | 32 KiB / 100 fields |
| Decoded request body | 1 MiB |
| Chunked wire-body bound | 2 MiB + 64 KiB |
| Chunk-size line / trailer section | 4 KiB / 8 KiB |
| Connections | 10,000 |
| Header read / body read | 10 s / 30 s |
| Keep-alive idle / response write | 30 s / 10 s |
| Close drain / shutdown grace | 250 ms / 10 s |
| Handler budget | 30 s (`DEFAULT_HANDLER_TIMEOUT`) |

A zero timeout is treated as already expired; use a large value to effectively
disable a phase timeout. The handler budget covers app/group middleware,
extraction, layers, guards, and the handler, returns 504, and does not limit
response streaming. Streaming responses need their own bounds and cancellation
discipline.

- **Body limits:** the engine's body limit is the hard outer pre-read bound.
  Enable `request-limits` and add `BodyLimit` for route/app policy; it rejects
  declared or buffered over-limit bodies and installs a per-body budget for
  streamed bodies. Streamed raw handlers must propagate `RequestBodyError::TooLarge`
  to get the 413 Problem Details response. Request decompression and multipart
  spooling are bounded; Zstandard request decoding rejects frames whose window
  exceeds the 8 MiB HTTP limit (RFC 9659), and Brotli uses the strict RFC 7932
  decoder (at most a 16 MiB window). Still set limits for the largest intended
  upload.
- **Concurrency and timeout middleware:** `ConcurrencyLimit` returns 503 with
  `Retry-After` when permits are exhausted (optionally after a short queue
  wait). `Timeout` returns 504 and cancels a cooperative `CancellationToken`
  when present. These are opt-in. The engine's shutdown grace and handler
  timeout remain in force.
- **Rate limiting:** `RateLimit` is opt-in and uses a bounded in-memory
  fixed-window store by default. Configure sliding-window or token-bucket
  algorithms and a Redis store for shared limits. The default key is the
  trusted client IP; a `key_header` is caller-controlled unless your middleware
  authenticates or overwrites it. Store I/O errors fail open, so use edge rate
  limits and monitoring when limiting is a security control. See [rate
  limiting](framework.md#rate-limiting).
- **Authentication brute force:** combine per-account lockout with IP/edge rate
  limits and step-up on sensitive routes. Do not let register, verify, reset,
  magic-link, TOTP, or recovery endpoints run without limits.
- **Static files and uploads:** static file serving is root-confined, and
  directory listings are opt-in. Signed storage upload/download tokens enforce
  expiry, size, and content-type constraints; keep the signing key secret and
  use the upload hook for validation/enqueueing rather than trusting the
  extension. Signed download responses always send
  `X-Content-Type-Options: nosniff`, force `Content-Disposition: attachment`
  for successful objects, and use `Cache-Control: private, no-store`. See
  [object storage](integrations.md#object-storage).

## Auditing, logging, and telemetry

- Enable the request tracing layer (`with_tracing`) for the `keldstone.request`
  span and completion event. It records method, path, request id, status, and
  latency; it does not add headers or bodies. Request ids are generated and
  incoming values are ignored unless explicitly trusted. Do not add
  authorization headers, cookies, or bodies to spans or log fields.
- Use `keldstone-telemetry` for a subscriber/OTLP export and keep its guard alive
  until shutdown. OTLP supports HTTP traces/metrics/logs; logs are derived from
  tracing and can contain application fields, so apply the same redaction rules
  as console logs. Send OTLP to a trusted collector over TLS and restrict
  access to collected data. See [OTLP endpoints](providers.md#otlp-endpoints) and
  [tracing/OpenTelemetry](integrations.md#tracing-and-opentelemetry).
- SQLx statement logging is opt-in through `keldstone-sqlx`'s `telemetry` feature.
  SQLx 0.9.1 emits SQL text/summary, row counts, elapsed time, and slow
  thresholds at target `sqlx::query`; its query events omit bound argument
  values, but SQL literals, comments, and interpolated SQL remain visible. Keep
  secrets out of SQL text, do not `Debug`-format SQLx `ConnectOptions` (driver
  options can contain credentials), and apply the same redaction, access, and
  retention rules as other logs. See [statement logging](integrations.md#statement-and-slow-statement-logging).
- SQLx query spans are opt-in through `keldstone-sqlx`'s `spans` feature and
  cover only call sites that explicitly use `QuerySpan` or `trace_query`. The
  span fields are caller labels, optional driver/system, duration, a bucketed
  row count, a safe error class, and an outcome; SQL text, bound parameters,
  credentials, and error messages have no API. Use static low-cardinality
  labels without secrets or identifiers. If SQLx statement logging is enabled
  separately, its SQL-text events can be parented to a span; the `spans`
  feature never enables it. See [query spans and pool
  readiness](integrations.md#query-spans-and-pool-readiness).
- `dev-errors` avoids request bodies, secrets, and stack traces and is
  loopback-first. The panel stores only metadata in its request log and mail
  activity view stores summaries without bodies or addresses; browser
  `localStorage` saved requests/environments may contain headers or bodies, so
  treat that browser data as sensitive.
- Application errors should cross the boundary through safe Problem Details
  types (`DbError`, migration and HTTP-client errors, and other bounded error
  mappings). Do not return provider error strings, SQL text, or token material
  to clients.
- Test redaction with `keldstone-testkit` snapshots and review logs in staging.
  The auth stores persist token hashes; `SecretString`, cookie keys, auth
  extractors, and SMTP configuration redact debug output, but application
  `Debug`/`Display` implementations can still defeat this.

## Dependency and feature selection

- Start from the empty core default. Enable only features the process uses;
  `batteries` compiles TLS, HTTP/2, HTTP/3, testing, dev error code, compression,
  OpenTelemetry, validation, WebSockets, and the rest of the web surface. It
  does not install middleware or routers, and it does not include UDS/systemd,
  XML/YAML, or the companion crates. See [what `batteries` includes](compatibility.md#what-batteries-includes).
- Do not ship `dev-errors` or the panel unless the deployment is a controlled
  development surface. If `batteries` is used, remember that `testing` and
  `dev-errors` are compiled even though the dev error stage is inactive until
  installed.
- Keep the application's SQLx/Redis/telemetry dependency majors aligned with the
  companions. Keldstone's SQLx and Redis dependencies enable runtime/client
  features but do not add SQLx or Redis TLS features; enable the matching TLS
  features on your direct dependency and use TLS URLs/network encryption where
  the deployment requires it.
- Review the resolved feature graph (`cargo tree -e features -i keldstone` and
  companion crates) and lock dependencies. Follow the [release
  checklist](release.md) and [compatibility matrix](compatibility.md).

## Migrations and rollout

- `keldstone-sqlx` wraps SQLx but does not schedule migrations. Run schema
  migrations as a separate deploy step with one migrator, not from every
  replica. `run_migrations` runs application migrations; `migration_status` and
  `verify_migrations` detect pending, dirty, missing, and checksum-mismatched
  entries; rollback is explicit and requires a down migration. See [database
  migrations](deployment.md#database-migrations) and [migration
  helpers](integrations.md#database-migrations-and-seaorm).
- Fixed-schema helpers (`setup_sqlite`/`setup_postgres`/`setup_mysql` and the
  crate-specific `setup_*` variants) create auth, org, audit, TOTP, webhook,
  API-key, and jobs tables. Run DDL once per deployment through the migration
  or admin step; do not have each replica race DDL at startup. Jobs schema must
  exist before workers start; Redis jobs need no schema.
- Use expand/contract migrations for rolling deploys: add compatible
  columns/tables first, deploy code, backfill, then remove old schema after the
  rollback window. Run `keldstone check --db --production`/`db verify` and review
  [the generated DB workflow](cli.md#diagnostics-and-contract-workflow). Keep
  migration files under version control with the code.
- RLS policies and grants belong in migrations. Never reset PostgreSQL's lease
  fencing sequence or the Redis lease fence counter; preserve them in backup
  and restore. If a migration changes job trace columns, apply the schema change
  before workers write trace fields.
- Apply schema setup for auth/orgs/webhooks/TOTP before exposing routes. After
  deploying, verify readiness, session/login flows, job workers, webhook
  delivery, and audit writes rather than assuming the DDL succeeded.

## Graceful shutdown and telemetry flush

- Starters handle SIGINT/SIGTERM and drain through the framework shutdown path.
  Service managers such as systemd should send SIGTERM and allow enough stop
  time for `shutdown_grace` plus worker/lifecycle cleanup. For socket-activated
  services, systemd owns the listener and stop semantics.
- `keldstone-stack`'s `AppRuntime::serve_until` runs shutdown in a fixed order:
  stop accepting/new HTTP, drain in-flight HTTP, drain job workers, stop
  lifecycle hooks in reverse order, then flush telemetry. Use it when the
  application has workers and telemetry; otherwise the same ordering is a good
  manual template.
- Drain workers so in-flight jobs can finish; jobs still rely on lease expiry
  for crash recovery. Release held leases when work completes. Failed delivery
  or job attempts must remain retryable. See [background
  workers](deployment.md#background-workers) and [observability and ordered
  shutdown](recipes.md#observability-and-ordered-shutdown).
- Keep the telemetry guard alive for the process lifetime. Its `shutdown()`/
  drop flushes configured providers; dropping it before worker/lifecycle
  shutdown loses final spans/metrics/logs.
- Flip readiness false as shutdown begins if the load balancer needs time to
  remove the instance. Readiness checks can be synchronous closures or async
  checks with per-check timeouts; update synchronous state from a background
  probe when needed. Liveness should only decide process restart.

## Backup and recovery

| State | Backup/restore expectation |
| --- | --- |
| Application SQL and fixed-schema tables | Back up the database with the application's normal encrypted, point-in-time backup. This includes auth users/tokens/sessions/remember-me, org memberships/invitations, audit events, jobs, webhook endpoint secrets/delivery records, and TOTP ciphertext. Verify restores, not just backups. |
| PostgreSQL lease sequence and rows | Keep the lease table and `keldstone_lease_token_seq` in the same backup. Never restore below a fencing token that downstream resources have already enforced. If the old sequence cannot be proven, stop writers and reconcile before resuming; resetting a sequence breaks fencing. |
| Redis | Sessions, rate-limit counters, login-lockout records, idempotency records, response cache, Redis jobs and queue limits, cache index and singleflight fence/result keys, and lease/fence keys may need RDB/AOF/HA persistence. If they are lost, sessions are dropped, rate-limit and lockout state resets, idempotency protection can be bypassed, cache singleflight tokens can be reused, and lease tokens can regress. The official stores and coordinators target standalone Redis and do not supply Cluster/Sentinel discovery. |
| Secrets and keys | Session/cookie keys, TOTP cipher keys, TLS private keys/certificates, ACME account credentials, webhook signing secrets, and JWT verification keys are not all stored in the app database. Back them up in the secret manager; a database restore without the matching encryption keys is not a recovery. Rotate/replace keys only with the documented overlap windows. |
| Audit and observability data | Audit sinks, OTLP backends, and logs are separate stores. Back them up where they are compliance evidence; do not assume the SQLx audit sink or memory sink covers every event. |

Recovery considerations:

- Jobs and webhooks are at-least-once. After a restore or Redis failover, expect
  duplicate or replayed attempts; idempotent handlers, idempotency keys, and
  outbox event ids are the defense. Replayed HTTP requests can also repeat
  effects if the idempotency store was lost.
- Redis failover semantics affect controls differently: rate-limit store errors
  fail open, session errors become safe server errors, and idempotency store
  errors return 503. Make readiness/alerting reflect Redis availability when
  those controls are required.
- Queue and webhook data hold payloads/secrets; back up and restore with the
  same access controls and encryption expectations as application data.
- Before restoring, stop writers or enter maintenance mode. Test that
  reconnecting workers do not claim leases with stale fencing tokens, and
  verify that RLS policy tables and grants were restored too.
- A stale cached response or idempotency record can outlive a data rollback.
  Clear or coordinate caches after restore when correctness matters.

## Deployment review checklist

- [ ] I know which controls are default (engine limits, safe error mapping) and
  which are explicitly mounted (security headers, trusted proxies, sessions,
  CSRF, auth, rate limits, audit).
- [ ] TLS is terminated at a correctly trusted proxy or in the app; HTTP/2/3
  exposure and `Alt-Svc`/UDP are intentional.
- [ ] Forwarded headers are accepted only from configured proxy IPs/CIDRs, and
  the proxy overwrites client-supplied values. The panel is not reachable
  through an untrusted proxy.
- [ ] Session/cookie keys are secret-managed and rotatable. Cookies are
  `Secure`/`HttpOnly`/`SameSite` as intended, and sessions use a shared store in
  multi-replica deployments.
- [ ] CSRF is active on cookie-authenticated mutation routes; CORS uses exact
  trusted origins without wildcard credentials; OAuth/passkey origins and
  redirects are allowlisted.
- [ ] Security headers/CSP are installed and reviewed for the UI, docs viewer,
  and panel; HSTS is HTTPS-only and subdomain scope is intentional.
- [ ] Auth defaults were reviewed (registration, verification, auto-link,
  public URL, password policy), lockout/rate limits are active, and OAuth state
  is replica-safe.
- [ ] SAML admin routes are owner/admin-authorized and CSRF-protected, IdP
  metadata is supplied and reviewed out of band, start/ACS endpoints are rate
  limited, and replicas share a SAML store and synchronized clocks.
- [ ] JWT issuer/audience/algorithms and JWKS transport are pinned; API keys are
  hashed and scoped; TOTP cipher keys are custodied; step-up covers sensitive
  routes; passkey RP ID/origin/stores are correct.
- [ ] Organization membership and tenant context are re-checked server-side;
  PostgreSQL RLS policies and the transaction-local tenant helper are tested
  across tenants.
- [ ] Jobs/webhook handlers are idempotent and durable; outbox consumers dedupe
  by event id; webhook receivers verify timestamps and signatures; outbound URL
  policy is public-only unless an allowlist is deliberate.
- [ ] Request/rate/resource limits cover the intended traffic and upload size;
  Redis failure behavior is understood and monitored.
- [ ] Secrets are not in source, images, or logs; audit/tracing/log fields are
  redacted; dev tools and dev error pages are not exposed.
- [ ] Production features exclude unnecessary `testing`, `dev-errors`, HTTP/3,
  and other unused surfaces; companion dependency majors match.
- [ ] Migrations are verified and run once in the deploy step; backups include
  SQL, Redis (if needed), secrets, lease sequences, and audit/telemetry stores;
  a restore has been exercised.
- [ ] HTTP drain, worker drain, lifecycle hooks, and telemetry flush are ordered;
  graceful shutdown and readiness behavior are verified in staging.
- [ ] The [limitations](limitations.md) and [provider caveats](compatibility.md#known-provider-and-backend-caveats)
  have been reviewed for the features actually enabled.

Continue with [provider recipes](providers.md) for concrete wiring and
[failure modes](providers.md#failure-mode-summary).

## Known advisory exceptions

`cargo deny check` runs in CI with `deny.toml`. Two advisories are explicitly
accepted because an upstream compatible upgrade is not available yet; they are
tracked for a later dependency pass:

- **RUSTSEC-2023-0071 (`rsa` 0.9 via `openidconnect`)** — a private-key timing
  side channel. Keldstone verifies provider tokens and public keys and does not
  perform RSA private-key operations. Upgrade tracking: openidconnect/rsa 0.10.
- **RUSTSEC-2026-0543 (`chrono` unmaintained)** — inherited from `cron` and
  `oauth2`; Keldstone uses UTC scheduling/time operations only. Migration is
  tracked with those upstream crates.

SQLx 0.9.1 resolves bundled SQLite through `libsqlite3-sys` 0.40.0
(SQLite 3.54.1), which clears RUSTSEC-2026-0459; its exception was removed from
`deny.toml`. SQLx 0.9 still accepts a `libsqlite3-sys` range, so applications
upgrading from SQLx 0.8 should refresh an existing lockfile with
`cargo update -p libsqlite3-sys` and keep it at 0.39.0 or newer. Quick-xml
advisories reached through OpenDAL 0.57 were removed by upgrading
`keldstone-storage` to OpenDAL 0.60 during the 1.0 release pass.
