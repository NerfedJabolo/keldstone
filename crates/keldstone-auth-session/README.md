# keldstone-auth-session

Session-based accounts for Keldstone: password registration and login, email
verification, password reset, magic links, remember-me, OAuth-ready
`Principal` integration, optional account lockout, and optional step-up
re-authentication.

The optional `mail` feature adds `keldstone-mail` delivery, and `audit` records
safe auth lifecycle events through `keldstone-audit`. Audit events never contain
email addresses, passwords, tokens, or cookies.

## Account lockout

Lockout is opt-in and uses a separate async store trait, so the existing
`AuthStore` trait and application account schema do not change.

```rust
use std::time::Duration;
use keldstone_auth_session::{
    AuthService, LoginThrottleConfig, MemoryLoginLockoutStore,
};

let service = AuthService::new(store)
    .with_clock(clock)
    .with_login_throttle(
        MemoryLoginLockoutStore::new(),
        LoginThrottleConfig::new(
            5,                         // failures that trigger lockout
            Duration::from_secs(900),  // observation window
            Duration::from_secs(900),  // lock duration
        ),
    );
```

- Login checks for an active lock before verifying the password.
- Invalid credentials record a failure for the normalized email, including
  when no account exists, and a valid password clears the state.
- Locked accounts receive a generic `429 Too Many Requests` problem response
  with `Retry-After`; known and unknown accounts are indistinguishable.
- Configured values are clamped to safe bounds. The in-memory store is
  bounded; the `keldstone-auth-sqlx` `lockout` feature provides a shared SQLx
  store. Stores receive opaque SHA-256 account keys, never raw email
  addresses.
- With the `audit` feature, `auth.login.lockout` records the transition to a
  lock and `auth.login.locked` records rejected attempts.

## Step-up authentication

Set `AuthConfig::step_up_ttl` (default ten minutes) and opt sensitive routes
into the guard individually:

```rust
let guard = service.step_up_guard();
app.post("/billing/charge")
    .guard(guard)
    .handle(charge);
```

The built-in `POST /auth/step-up` route accepts `{ "password": "..." }` and
verifies the current user's password again. It is mounted with the other auth
routes, requires an authenticated session, participates in configured login
throttling, and records `auth.step_up` audit events when audit is enabled.

`AuthService::mark_step_up(session)` marks after an application-defined
re-authentication, `is_step_up(session)` checks the marker, and
`clear_step_up(session)` removes it and cancels any pending step-up magic link.
The marker is an internal typed session value containing only the user id and
expiry timestamps. It never contains an email address, password, token, or
other secret. Missing or stale markers are rejected with a safe `403 Forbidden`
problem response; a session without an authenticated user yields `401
Unauthorized`.

An explicit `Session::regenerate()` preserves the marker, while sign-in paths
(`sign_in_session`, the login/magic-link routes, and remember-me sign-in)
clear it so a new sign-in cannot inherit an old step-up. Sign-in paths also
clear any pending step-up magic link.

### Passwordless step-up (email magic link)

Signed-in users without a usable password can complete step-up with a
single-use email link:

```text
POST /auth/step-up/magic-link          (authenticated; no request body)
POST /auth/step-up/magic-link/consume  { "token": "..." }
```

The request route always uses the signed-in user's stored email address; it
does not accept a client-supplied email. The email action URL is
`{public_url}/auth/step-up/magic-link?token={token}`. The service API is:

```rust
// Both methods require an authenticated Session.
let maybe_token = service
    .request_step_up_magic_link_with_locale(&session, locale)
    .await?;
service
    .consume_step_up_magic_link(&session, &token)
    .await?;
```

- **Token storage and purpose:** step-up links reuse the existing
  `TokenPurpose::MagicLink` store path and single-use consumption, so no
  public enum, `AuthStore` trait, or schema change is required. The raw token
  carries the published `STEP_UP_MAGIC_LINK_TOKEN_PREFIX` (`stepup_`). The
  ordinary `POST /auth/magic-link/consume` route (and
  `AuthService::consume_magic_link`) rejects that prefix, and the step-up
  consume path rejects ordinary magic-link tokens. A token therefore cannot
  be used to sign in through the built-in routes, and a normal sign-in link
  cannot complete step-up. Applications that bypass these routes and call
  `AuthStore::consume_token(..., TokenPurpose::MagicLink, ...)` directly are
  responsible for preserving that separation.
- **Lifetime and replay:** tokens use `AuthConfig::magic_token_ttl` (default
  fifteen minutes), are consumed atomically through `AuthStore`, and are
  deleted on use. Expired, replayed, malformed, and foreign tokens all return
  the same safe `400 Bad Request` problem (`step-up link is invalid or
  expired`) without writing a step-up marker.
- **User and session binding:** the stored token is owned by the signed-in
  user id, and the request also stores only the token's SHA-256 hash in a
  private session key. Consumption requires the same session and the same
  user id; a different session, even for the same user, is rejected without
  consuming the token. Requesting another link replaces the pending binding,
  so only the most recently requested link works in that session. New
  sign-ins, logout, successful consumption, `clear_step_up`, and successful
  password/magic-link sign-ins remove the session binding. The raw token is
  never stored in the session.
- **Mail:** delivery uses the configured `AuthMailer` and
  `AuthEmailTemplates`. Step-up mail uses `AuthEmailKind::MagicLink` (the
  public enum is kept stable) and the `auth.email.magic_link.subject` /
  `auth.email.magic_link.body` catalog keys; custom templates can inspect the
  distinct step-up action URL. Without a configured mailer the request route
  still returns `{ "ok": true }` and stores a token, but sends nothing and
  never exposes the raw token in the response or logs. The `AuthService`
  request methods return `Some(raw_token)` for applications that deliver mail
  themselves, matching `request_magic_link`.
- **Audit and errors:** with the `audit` feature, a successful request records
  `auth.step_up.magic_link_request`; consumption records `auth.step_up` with
  `Success` or `Denied`. Events contain only the actor id, action, and
  outcome: no email address, raw token, token hash, password, or cookie.
  Requesting or consuming without an authenticated session returns `401
  Unauthorized`; other failures use the generic invalid-link error.
- **Rate limits and lockout:** this flow follows the existing magic-link login
  behavior. It does not participate in password login throttling or
  account lockout, and invalid step-up tokens do not increment password
  failures. The built-in password `POST /auth/step-up` route and its lockout
  behavior are unchanged. As with magic-link login, add IP/edge rate limiting
  and a resend policy appropriate for your deployment; the crate does not
  provide a built-in per-IP limiter for email links.

These routes and methods are additive. Existing password step-up remains the
default, existing magic-link login tokens and public enums are unchanged, and
no store migration is required. Applications that previously used
`mark_step_up` with their own passwordless verification can switch to the
service methods or routes without changing their account store.

## Localized email (optional)

The optional `i18n` feature adds catalog-backed email copy. Email behavior is
unchanged unless you opt in: without `with_i18n` (or a custom
`AuthEmailTemplates` renderer via `with_email_templates`), all existing English
subjects and bodies stay byte-for-byte the same.

```rust
use std::sync::Arc;
use keldstone_i18n::LocaleMiddleware;

let catalog = Arc::new(catalog);
let service = AuthService::new(store)
    .with_mailer(mailer)
    .with_i18n(Arc::clone(&catalog));
let app = App::new(state).layer(LocaleMiddleware::from_catalog(&catalog));
AuthRouter::new(Arc::new(service)).mount(&mut app)?;
```

Verification, reset, and magic-link routes forward the negotiated
`keldstone_i18n::Locale` extension to the renderer and use these catalog keys:

- `auth.email.verify.subject` and `auth.email.verify.body`
- `auth.email.reset.subject` and `auth.email.reset.body`
- `auth.email.magic_link.subject` and `auth.email.magic_link.body`

Passwordless step-up email uses the `auth.email.magic_link.*` keys as well,
with the step-up action URL as `{url}`.

Body messages receive the placeholder `{url}` for the complete action URL. The
default English copy for these keys is documented in the `keldstone-i18n`
README. Missing keys follow catalog fallback rules (requested locale, catalog
default, then key). Without a `Locale` extension the catalog default locale is
used; `*_with_locale` service methods let background jobs select a locale.

The `i18n` feature depends on `keldstone-i18n` with `default-features = false`.
Enable `keldstone-i18n`'s `json`/`toml` features on your direct dependency when
loading catalogs from files.

## Validation

```sh
cargo test -p keldstone-auth-session --features audit,mail,i18n
cargo clippy -p keldstone-auth-session --all-targets --features audit,mail,i18n -- -D warnings
```
