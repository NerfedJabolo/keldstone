# keldstone-auth-ui

Embedded login, registration, account, verification, password-reset, and
magic-link pages for applications that mount `keldstone-auth-session`'s JSON
`AuthRouter`.

```rust
use keldstone_auth_ui::AuthUi;

let auth_ui = AuthUi::new();
auth_ui.mount(&mut app)?;
```

The default base path is `/auth`, matching the auth email links and the default
`AuthRouter` prefix. The pages call the existing same-origin JSON endpoints; no
proxy or additional auth backend is introduced. OAuth provider links and passkey
browser ceremonies are opt-in through `AuthUi::oauth_providers` and
`AuthUi::passkeys`; provider callbacks and passkey storage remain owned by the
matching auth routers.

API failures are written into the existing inline status element beside the
control that triggered them, so repeated failures replace the previous message
instead of adding duplicate error nodes. Logout failures remain visible on the
account page.

The mount validates the page prefix and the OAuth/passkey prefixes as
root-relative URL paths. Values containing quote, angle-bracket, newline,
query, fragment, or traversal characters fail with
`AuthUiMountError::InvalidPrefix` before any route is registered. Values
interpolated into the page HTML and inline configuration script are escaped
even after validation.

UI responses carry `Cache-Control: no-store`, `Pragma: no-cache`,
`X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
`Referrer-Policy: no-referrer`, and `RECOMMENDED_CSP`. Because the page embeds
one inline configuration script, applications that layer `SecurityHeaders`
after the UI must configure `keldstone_auth_ui::RECOMMENDED_CSP` (or an
equivalent policy) instead of the default `default-src 'none'` CSP.
