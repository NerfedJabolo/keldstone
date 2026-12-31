# keldstone-auth-oauth

OAuth2/OIDC authorization-code login clients with PKCE for Keldstone. It supports
OIDC discovery providers and explicit OAuth2 endpoints (including a GitHub
preset), and exposes an `OAuthRouter` that signs users in through
`keldstone-auth-session`.

The client returns provider identities. Account linking, session issuance, and
the rest of the account lifecycle stay in `keldstone-auth-session`; this crate
does not implement an authorization server or store provider tokens.

## Cargo features

None. Both OIDC and explicit OAuth2 providers are available in the default
build.

## Quick start

```rust
use std::sync::Arc;

use keldstone::App;
use keldstone_auth_oauth::{OAuthClient, OAuthRouter, ProviderConfig};

let client = Arc::new(
    OAuthClient::new()
        .with_provider(
            "github",
            ProviderConfig::github(client_id, client_secret, redirect_uri),
        )
        .with_provider(
            "oidc",
            ProviderConfig::oidc(issuer, oidc_client_id, Some(oidc_secret), redirect_uri),
        ),
);

let router = OAuthRouter::new(client, auth.clone())
    .success_redirect("/account");
router.mount(&mut app)?;
```

Here `auth` is an `Arc<AuthService<B>>` from `keldstone-auth-session`. Mount the
router on an application whose sessions stack is already installed
(`CookieManager` and `Sessions`; the auth layer serves the rest of the account
routes). The callback requires the `Session` extension and uses
`AuthService::sign_in_session`. The router adds:

- `GET /auth/oauth/{provider}/start` — redirects to the provider.
- `GET /auth/oauth/{provider}/callback` — exchanges the code, resolves the
  account through `AuthService::external_login`, and signs in; it redirects to
  the configured `success_redirect` or returns the user as JSON.

Use `.prefix("/...")` to change the route prefix. The client is also usable
without the router: `OAuthClient::begin(provider)` returns an authorization URL
and state, and `OAuthClient::complete(provider, code, state)` returns an
`OAuthIdentity`.

## Supported providers

- `ProviderConfig::oidc`: issuer discovery, client credentials, redirect URI,
  and requested scopes. Tokens are exchanged with PKCE and the ID token is
  verified, including the stored nonce.
- `ProviderConfig::OAuth2`: explicit authorization, token, and user-info
  endpoints plus JSON field names for subject, email, and email-verified.
  `ProviderConfig::github` supplies the GitHub endpoints, `read:user` and
  `user:email` scopes, and public-email mapping.
- Scopes are explicit per provider. Request and callback state is single-use
  and checks provider and type.

## Guarantees and limits

- Only the authorization-code flow with PKCE (S256) is implemented. Device,
  implicit, and client-credentials flows and token refresh are not provided.
- Pending login state is held in process memory, bounded to 10,000 entries,
  with a 10-minute default TTL (`.with_state_ttl(...)`). Multi-node
  deployments must route each start/callback pair to the same replica or
  supply their own shared pending-state store; this crate does not include one.
  State expiry and cleanup use the client clock: `.with_clock(clock)` accepts
  an `Arc<dyn keldstone_clock::Clock>` (the default is `SystemClock`), so tests
  can drive state expiry with `ManualClock`.
- The client returns an `OAuthIdentity` only. Access and refresh tokens are not
  retained or exposed. Linking and session policy live in `AuthService`.
  `AuthConfig::allow_external_registration` controls new-account creation and
  defaults to enabled; creating an account requires a verified email.
  `AuthConfig::auto_link_verified_email` defaults to disabled, so an existing
  account with the same email is not linked unless you enable it (and the
  provider marks the email verified).
- OAuth/OIDC errors are reported with safe, short messages. The callback echoes
  a provider-supplied `error` query value in a bounded 401 detail, but token
  and user-info response bodies are not returned to clients. Network exchanges
  use rustls and do not log tokens.
- Secrets for provider clients belong in configuration/secrets management, not
  source control. Redirect URIs must exactly match the provider registration.
- Provider endpoints are hardened against SSRF: the issuer, discovered
  authorization/token/user-info/JWKS endpoints, and explicit OAuth2 endpoints
  must use HTTPS and resolve to public addresses by default. Requests use a
  bounded timeout, do not follow redirects, disable environment proxies, and
  validate resolved addresses at connection time. Explicit local-development
  escapes are `OAuthClient::allow_provider_host(...)`,
  `allow_private_provider_addresses(true)`, and
  `allow_insecure_provider_http(true)`; keep them disabled for untrusted or
  tenant-controlled provider configuration.

## Documentation

- [OAuth/OIDC and passkeys](../../docs/integrations.md#oauthoidc-and-passkeys)
  and [authentication companions](../../docs/integrations.md#authentication-companions).
- [Batteries and feature reference](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- [`keldstone-auth-session` documentation](../keldstone-auth-session/README.md) —
  sessions, `external_login`, and auth layers.
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-auth-session`](../keldstone-auth-session) — accounts, sessions, and
  linking policy.
- [`keldstone-auth-ui`](../keldstone-auth-ui) — embedded browser login pages.
- [`keldstone-auth-passkey`](../keldstone-auth-passkey) and
  [`keldstone-auth-jwt`](../keldstone-auth-jwt) — other credential/verification
  mechanisms.
