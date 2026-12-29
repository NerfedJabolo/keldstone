# ADR 0038: Interactive authentication, OAuth/OIDC, and passkeys

- Status: Accepted
- Date: 2026-12-27
- Scope: Wave B of the post-1.0 application capability expansion
- Related: [Capability roadmap](../application-capabilities-roadmap.md), [ADR 0037](0037-application-jobs-mail-and-notifications.md)

## Context

Keldstone already ships request-level auth extractors, JWT/JWKS verification,
Argon2id password hashing, authorization guards, sessions, CSRF, cookies, and
rate-limit stores. Applications still had to assemble the account lifecycle:
registration, session fixation rotation, email verification, password reset,
remember-me, OAuth/OIDC login, and passkeys.

Wave B keeps these as opt-in companion crates rather than core defaults. The
core receives one additive security primitive: session-id regeneration.

## Decisions

1. **Accounts use caller-owned stores.** `keldstone-auth-session` defines an
   application-owned `AuthStore` with an in-memory implementation for tests;
   `keldstone-auth-sqlx` provides optional fixed-schema stores for SQLite,
   PostgreSQL, and MySQL. Applications may instead map the trait to their own
   schema.
2. **Rotation is a core session primitive.** `Session::regenerate()` preserves
   data, marks the old id for deletion, and causes the sessions middleware to
   delete the old record and issue a new signed cookie. Login and privilege
   changes call it before writing the authenticated user.
3. **Route modules are API-first.** `AuthRouter` mounts JSON endpoints under a
   configurable prefix. It does not ship HTML pages; applications choose
   templates or SPAs. `AuthLayer` populates typed `CurrentUser` and Keldstone
   `Principal` extensions. Session and cookie middleware remain explicit
   application layers so ordering and keys stay app-owned.
4. **Secrets and tokens stay bounded.** Passwords are Argon2id hashes via
   `keldstone-auth-password`; email/reset/magic tokens are random, single-use,
   stored only as SHA-256 hashes, and bounded by TTLs. Remember-me tokens are
   opaque, hashed, rotated on use, and revoked on logout/password reset/all-
   sessions logout. Auth errors are generic where enumeration could occur.
5. **Email delivery is a boundary trait.** `AuthMailer` avoids a hard mail
   dependency; the optional `mail` feature provides `MailAuthMailer` over
   `keldstone-mail`. No provider credentials or message bodies are logged.
6. **OAuth is client-side login only.** OAuth/OIDC providers are configured
   with authorization-code + PKCE and discovery/state/nonce validation; Keldstone
   does not become an authorization server. Account linking is explicit and
   never silently links unverified email.
7. **Passkeys use WebAuthn maintenance crates.** Challenges are short-lived,
   single-use, and request/session-bound; credential stores are app-owned.
   No hand-rolled WebAuthn or FIDO2 protocol is added.

## Implementation progress

- Core `Session::regenerate()` and old-cookie invalidation are implemented and
  covered by a session rotation test.
- `keldstone-auth-session` implements accounts, password login, email
  verification, password reset, magic links, remember-me, session index/revoke,
  current-user middleware, and JSON route mounting; memory-store and route
  integration tests pass.
- `keldstone-auth-sqlx` implements fixed-schema stores and setup helpers for
  SQLite/PostgreSQL/MySQL; SQLite store and service tests pass. The full
  starter mounts the session-based auth routes and initializes the auth schema.
- `keldstone-auth-oauth` implements OIDC discovery with authorization-code + PKCE,
  nonce/state verification, and explicit-endpoint OAuth2 (including a GitHub
  preset) with JSON user-info mapping, plus a mountable `OAuthRouter` for
  start/callback/session issuance. Tests cover URL/PKCE/state construction,
  preset mapping, and a mock-provider code exchange/user-info flow.
- `AuthService::external_login` resolves linked identities, creates verified
  external accounts when enabled, and never silently links an existing
  unverified address. The store trait includes external identities for memory
  and SQLx stores.
- `keldstone-auth-passkey` wraps `webauthn-rs` passkey registration and
  authentication ceremonies with a server-side pending-state map, TTL/bounds,
  and an app-owned credential store. Its challenge and missing-credential
  paths are tested. A soft authenticator fixture now completes registration,
  assertion verification, and counter update through the service.
- OAuth route/account-linking wiring, passkey registration/login HTTP routes,
  PostgreSQL/MySQL auth-store driver tests, and the successful authenticator
  fixture are present; the Wave B gate is closed.
