# rustify-auth-ui

Embedded login, registration, account, verification, password-reset, and
magic-link pages for applications that mount `rustify-auth-session`'s JSON
`AuthRouter`.

```rust
use rustify_auth_ui::AuthUi;

let auth_ui = AuthUi::new();
auth_ui.mount(&mut app)?;
```

The default base path is `/auth`, matching the auth email links and the default
`AuthRouter` prefix. The pages call the existing same-origin JSON endpoints; no
proxy or additional auth backend is introduced. Passkey/OAuth browser-glue
pages are not included yet.
