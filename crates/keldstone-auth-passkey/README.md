# keldstone-auth-passkey

WebAuthn/passkey registration and authentication ceremonies for Keldstone,
implemented over `webauthn-rs`. Credentials are stored through an
application-owned `PasskeyStore`, and mountable routes connect the ceremonies
to `keldstone-auth-session`.

The crate verifies browser ceremony responses and updates credential counters.
It does not create users or silently link an unverified identity to an
existing account; that policy belongs to the account/session layer.

## Cargo features

None.

## Quick start

```rust
use std::sync::Arc;

use keldstone_auth_passkey::{MemoryPasskeyStore, PasskeyRouter, PasskeyService};

let service = Arc::new(PasskeyService::new(
    "example.com",            // relying-party id (registrable domain)
    "https://example.com",    // browser origin
    MemoryPasskeyStore::new(),
)?);

let router = PasskeyRouter::new(service, auth.clone());
router.mount(&mut app)?;
```

`MemoryPasskeyStore` is for tests and single-process use. Applications should
implement `PasskeyStore` for their own database; its `load`/`save` methods
replace a user's passkey set after registration or a counter update.
`PasskeyService::new` returns `PasskeyError` for an invalid RP origin or
relying-party configuration.

## Routes and API

`PasskeyRouter` mounts JSON routes under `/auth/passkeys` by default
(`.prefix(...)` changes the prefix):

| Route | Behavior |
| --- | --- |
| `POST .../register/start` | Requires an authenticated `CurrentUser`; starts registration. |
| `POST .../register/finish` | Verifies the credential and saves it for the user. |
| `POST .../login/start` | Takes an email, finds the account, and starts authentication. |
| `POST .../login/finish` | Verifies the assertion, updates counters, and signs in through the auth service. |

`PasskeyService` exposes the same flow directly:
`start_registration`, `finish_registration`, `start_authentication`,
`finish_authentication`, and `finish_authentication_ceremony`. The router
requires the sessions/auth middleware stack; login completion needs a
`Session` extension. The registration routes require the auth layer's
`CurrentUser` extension.

For browser UI, `keldstone-auth-ui` can enable passkey ceremonies when its
`.passkeys(true)` option and matching router prefix are configured.

## Guarantees and limits

- Ceremony state is server-side, not serialized into cookies. It is held in
  process memory with a 600-second default TTL (`.with_ttl(...)`) and a
  10,000-pending-ceremony cap. Expiry and cleanup use the service clock:
  `.with_clock(clock)` accepts an `Arc<dyn keldstone_clock::Clock>` (the default
  is `SystemClock`), so tests can drive ceremony expiry with `ManualClock`.
  Multi-replica deployments must pin a ceremony to the replica holding its
  state or add a shared pending-state store; none is included here.
- The relying-party id and origin must match what the browser presents.
  Configuration is validated when the service is built. Registration requires
  an already-authenticated account; login resolves a known account by email.
- The application owns credential persistence and concurrency. Save failures
  are returned as errors. A successful authentication updates and saves a
  changed authenticator counter only when the store reports one.
- Route handlers collapse ceremony failures into short generic responses; the
  service's `PasskeyError` carries bounded operation messages. Do not log
  credential payloads. Login resolves an account by submitted email but does
  not prove control of that email; account linkage remains an explicit
  application decision. `POST .../login/start` returns the same generic 401 for
  an unknown email and for an existing account without a registered passkey;
  only accounts that can complete a passkey login receive a challenge.
  Status and body parity do not remove the timing difference between the
  not-found lookup and loading an account's passkey set; rate-limit this
  endpoint like other credential flows if timing is in your threat model.
- Contract schemas enumerate the `webauthn-rs` extension inputs and credential
  client-extension results (`extensions` and the `clientExtensionResults`
  alias) that the crate currently accepts. Unknown future extension keys remain
  accepted by the JSON payloads, but generated clients do not type them until
  the schemas are extended.
- Browser WebAuthn ceremonies are operator-verified rather than
  CI-browser-tested.

## Documentation

- [OAuth/OIDC and passkeys](../../docs/integrations.md#oauthoidc-and-passkeys).
- [Authentication companions](../../docs/integrations.md#authentication-companions).
- [Batteries and feature reference](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- [Rust framework guide](../../docs/framework.md) for sessions and auth
  layers.
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-auth-session`](../keldstone-auth-session) — the account store,
  `CurrentUser`/`Principal`, and session sign-in.
- [`keldstone-auth-ui`](../keldstone-auth-ui) — embedded browser ceremonies.
- [`keldstone-auth-sqlx`](../keldstone-auth-sqlx) — fixed-schema account and
  session persistence.
- [`keldstone-auth-jwt`](../keldstone-auth-jwt) and
  [`keldstone-auth-oauth`](../keldstone-auth-oauth) — other authentication
  mechanisms.
