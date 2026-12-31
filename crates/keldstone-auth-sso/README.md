# keldstone-auth-sso

Enterprise per-organization OIDC single sign-on for Keldstone applications.

`keldstone-auth-sso` adds enterprise OIDC SSO connections on top of
`keldstone-auth-session` accounts and `keldstone-orgs` organizations. Each
connection belongs to one organization and carries its own issuer, client,
redirect URI, scopes, allowed email domains, auto-join policy, and default role.
This first production slice implements OIDC authorization-code login only.
SAML Web SSO is provided by the separate `keldstone-auth-saml` companion (see
[SAML](#saml)).

The crate is opt-in: the core `keldstone` dependency graph does not change, no SQL
driver or audit sink is enabled by default, and the default provider is the only
component that performs network discovery.

## Features

| Feature | Effect |
| --- | --- |
| default | Bounded memory store, `SsoService`, login/admin routers, and the discovery-based provider. |
| `audit` | Safe `keldstone-audit` events for `sso.*` actions; also enables `keldstone-orgs/audit` so applications can attach the same sink to `OrgService`. |
| `sqlx` | Generic `SqlxSsoStore<DB>` and fixed-schema `setup` helpers for SQLx 0.9. |
| `sqlite` | Enables `sqlx/sqlite`, `SqlxSsoStore`, and `setup_sqlite`. |
| `postgres` | Enables `sqlx/postgres`, `SqlxSsoStore`, and `setup_postgres`. |
| `mysql` | Enables `sqlx/mysql`, `SqlxSsoStore`, `setup_mysql`, and MySQL RSA support. |

No SQL driver, audit sink, or live network access is enabled by default.

## Public API

### Models

- `SsoConnection { id, organization_id, display_name, issuer_url, client_id,
  redirect_uri, scopes, allowed_email_domains, auto_join, default_role, enabled,
  has_client_secret, created_at, updated_at }`.
  This is the public service and API shape. It has no secret field and is
  serializable as camelCase JSON. `has_client_secret` only says whether a secret
  is configured.
- `SsoConnectionRecord { connection, client_secret: Option<EncryptedSsoSecret> }`.
  Store-level shape. `Debug` redacts the encrypted value and the record is not
  serializable.
- `NewSsoConnection`, `UpdateSsoConnection`.
  Create/update inputs. `UpdateSsoConnection` fields are optional; omitted
  fields keep their current value. Enabled state is changed with
  `set_connection_enabled` or the dedicated enable/disable routes rather than
  update. `clear_client_secret` removes the configured secret and cannot be
  combined with a new `client_secret`.
- `ClientSecret`. Write-only secret input. `Debug` and `Display` print
  `<redacted>`; call `expose_secret()` only when handing the value to the cipher
  or provider.
- `EncryptedSsoSecret { ciphertext, nonce }`, `PendingSsoLogin`, `SsoStart`,
  `SsoLogin`, `SsoLoginResponse`.
  `PendingSsoLogin` and `SsoStart` redact their sensitive fields from `Debug`.
  `SsoLogin` is the service result before session issuance; `SsoLoginResponse`
  is the safe callback JSON response.
- `Role` is re-exported from `keldstone-orgs` for `default_role`.

### Service

`SsoService<B, O, S>` where `B: AuthStore`, `O: OrgStore`, and `S: SsoStore`.

Construction and configuration:

```rust
let service = SsoService::new(
    sso_store,              // MemorySsoStore or SqlxSsoStore
    auth,                   // Arc<AuthService<B>>
    organizations,          // Arc<OrgService<O>>
    ClientSecretCipher::new(key), // caller-provided 32-byte key
)
.with_clock(clock)          // Arc<dyn keldstone_clock::Clock>
.with_pending_ttl(Duration::from_secs(600))
.with_oidc_provider(provider); // default: OpenIdConnectProvider
```

`with_pending_ttl` clamps the lifetime to one second through one hour.
`with_audit(sink)` is available with the `audit` feature. The service is
cloneable and cheap to share through an `Arc`.

Administration:

- `create_connection(actor_id, NewSsoConnection) -> SsoResult<SsoConnection>`
- `list_connections(actor_id, organization_id) -> SsoResult<Vec<SsoConnection>>`
- `get_connection(actor_id, organization_id, connection_id) -> SsoResult<SsoConnection>`
- `update_connection(actor_id, organization_id, connection_id, UpdateSsoConnection) -> SsoResult<SsoConnection>`
- `enable_connection(...)`, `disable_connection(...)`, and
  `set_connection_enabled(..., enabled)`
- `delete_connection(actor_id, organization_id, connection_id) -> SsoResult<()>`

Every administration method verifies an owner or admin membership in the
organization through `OrgService`; clients' organization and connection ids are
only candidates. Store failures and role checks map to safe
`SsoError`/`ProblemDetails` responses.

Login and discovery:

- `discover(organization_id, email) -> SsoResult<SsoConnection>` resolves
  exactly one enabled connection for the email's domain inside one organization.
- `discover_by_domain(organization_id, domain) -> SsoResult<SsoConnection>`
  resolves one connection for an already-extracted domain, for example after an
  application has verified the email itself.
- `discover_by_email(email) -> SsoResult<SsoConnection>` resolves exactly one
  enabled connection across all organizations. It is intended for email-first
  login screens.
- `start(connection_id) -> SsoResult<SsoStart>` starts authorization-code +
  PKCE + state + nonce.
- `complete(connection_id, code, state) -> SsoResult<SsoLogin>` consumes the
  one-time state, exchanges the code through the provider, validates the
  verified email/domain, resolves the account, optionally joins the
  organization, and returns the login.

Discovery uses an email's **syntactic** domain only as a routing hint and never
proves ownership. More than one matching connection returns an explicit
`409 Conflict`; there is no silent "first match" fallback. Connections whose
allowed-domain list is empty are excluded from discovery.

Validation rules:

- The issuer and redirect URI must be absolute HTTPS URLs. Plain HTTP is
  accepted only for loopback hosts (`localhost`, loopback IPs) for development.
- The issuer must have no query or fragment; the redirect URI must have no
  fragment. Credentials in URLs are rejected.
- The `email` scope is required. `openid` is always added by the OIDC client and
  is removed from configured extra scopes. An empty scope list selects `email`
  and `profile`.
- Allowed domains are normalized to lowercase and validated as ASCII hostname labels.
  Internationalized domains must be supplied in punycode form for this slice.
  An empty allowed-domain list still permits provider-verified logins (subject
  to auth-session registration/linking configuration) but disables discovery
  and auto-join; configure domains when access must be restricted.
- `default_role` can never be `owner`.
- `auto_join` requires at least one allowed email domain.
- Empty client secrets are rejected.
- A connection's `(organization_id, issuer_url, client_id)` combination is
  unique, enforced by stores as well as the service.

### Provider boundary

`OidcProvider` is the protocol boundary:

```rust
pub trait OidcProvider: Send + Sync + 'static {
    fn authorization_request<'a>(
        &'a self,
        connection: &'a SsoConnection,
        state: &'a str,
    ) -> OidcFuture<'a, OidcAuthorization>;

    fn exchange_code<'a>(
        &'a self,
        connection: &'a SsoConnection,
        client_secret: Option<&'a str>,
        code: &'a str,
        pkce_verifier: &'a str,
        nonce: &'a str,
    ) -> OidcFuture<'a, OidcIdentity>;
}
```

`OpenIdConnectProvider` is the default. It performs OIDC discovery for the
connection issuer, creates a fresh PKCE S256 verifier/challenge and nonce,
sends the configured redirect URI and extra scopes, exchanges the code with the
decrypted client secret and verifier, and verifies the ID token's signature,
issuer, audience, expiry, and nonce through `openidconnect`. It uses a
10-second timeout, does not follow HTTP redirects, disables environment
proxies, and resolves hostnames through a public-address policy. The issuer,
discovered authorization/token/user-info/JWKS endpoints, and remote JWKS URL
must use HTTPS and a public destination by default, so a tenant-configured
issuer or a malicious discovery document cannot reach loopback, private,
link-local, or cloud-metadata addresses. Discovery is not cached.

For a local development IdP, use the configurable
`ConfiguredOpenIdConnectProvider` variant, opt in narrowly, and inject it with
`with_oidc_provider`:

```rust
let provider = keldstone_auth_sso::ConfiguredOpenIdConnectProvider::new()
    .allow_insecure_http(true)
    .allow_host("127.0.0.1");
let service = service.with_oidc_provider(provider);
```

`allow_private_addresses(true)` is a broader escape hatch; `allow_host(...)`
should be preferred so only the named development host is exempt. These
exceptions apply to URL validation and connection-time DNS resolution. The
connection admin API accepts loopback issuer URLs for development, but logins
through the default `OpenIdConnectProvider` still require the explicit
`ConfiguredOpenIdConnectProvider` opt-in.

`OidcIdentity { subject, email, email_verified }` must come only from verified
ID-token claims. A custom provider is responsible for the same guarantees.

## Routers

`SsoRouter` mounts login routes under `/auth/sso` by default:

| Method | Path | Notes |
| --- | --- | --- |
| `GET` | `/auth/sso/{connection_id}/start` | Redirects the browser to the provider. |
| `GET` | `/auth/sso/{connection_id}/callback` | Consumes state, completes login, signs into the session, then redirects or returns `SsoLoginResponse`. |

`SsoRouter::prefix(..)` and `SsoRouter::success_redirect(..)` configure the
prefix and post-login redirect. Callback login requires the application's
session middleware (`keldstone::sessions::Sessions`). The callback returns `401`
for state, provider, email, or domain failures and never reflects the provider's
raw `error` query value.

`SsoAdminRouter` mounts management routes under `/auth/sso/admin`:

- `POST /organizations/{organization_id}/connections`
- `GET /organizations/{organization_id}/connections`
- `GET /organizations/{organization_id}/connections/{connection_id}`
- `PATCH /organizations/{organization_id}/connections/{connection_id}`
- `POST /organizations/{organization_id}/connections/{connection_id}/enable`
- `POST /organizations/{organization_id}/connections/{connection_id}/disable`
- `DELETE /organizations/{organization_id}/connections/{connection_id}`

Admin routes require `keldstone-auth-session`'s `AuthLayer` to have inserted
`CurrentUser`; missing authentication is `401`, and a member without owner/admin
rights is `403`. Responses never include a client secret. Create and update
bodies accept a write-only `clientSecret`; update also accepts
`clearClientSecret`. The create body defaults `enabled` to `true` and
`defaultRole` to `member`.

## Account and organization integration

On a successful callback, the service resolves the account with
`AuthService::external_login("sso:{connection_id}", subject, Some(email), true)`
after it has validated the provider's verified email and domain policy. New
account creation and linking of an existing unlinked email therefore follow
`AuthConfig::allow_external_registration` and
`AuthConfig::auto_link_verified_email`; this crate does not silently link an
existing account by email. Identity namespaces are connection-scoped, so
preserve connection ids when stable links matter.

If `auto_join` is enabled and the verified email domain is in the connection's
allowed list, the service calls
`OrgService::provision_membership(organization_id, user_id, default_role)`. The
first login creates the membership; later logins return it unchanged. The
configured default role never changes an existing role, and the owner role is
rejected. Membership creation does not change the user's active organization.

`OrgService::provision_membership` is a trusted server-side hook added to
`keldstone-orgs` for this integration. It is not exposed by `OrgRouter`, preserves
existing APIs, returns `(Membership, created)`, and records
`orgs.membership.provision` when organization audit is configured. The
`OrgStore::create_membership` store method has a default unsupported
implementation so existing custom stores continue to compile; override it to
support provisioning.

## Security model

- **Login binding**: authorization code + PKCE S256 + unpredictable state +
  nonce. Only the SHA-256 digest of state is stored. Pending records are consumed
  atomically once by the memory or SQLx store.
- **Encryption at rest**: client secrets and pending PKCE verifier/nonce data are
  encrypted with `ClientSecretCipher`, an AES-256-GCM cipher using a
  caller-provided 32-byte key. Associated data binds a client secret to its
  organization and connection, and pending data to its connection and state
  hash. Stores only receive ciphertext.
- **Redaction**: raw client secrets, state values, authorization URLs, and
  pending-login values are redacted from `Debug`; public connection JSON has no
  secret. Admin responses omit secrets entirely.
- **State and callback binding**: the callback resolves the connection from the
  server-side pending record. The route connection id must match it, and the
  connection's organization comes from the stored record, never the request.
- **Verified identity only**: the provider must verify the ID token. The
  service rejects missing emails, unverified emails, invalid emails, and
  emails whose domain is not allowed when the connection has a domain list.
- **Safe auto-join**: a domain must be both verified and explicitly allowed.
  The owner role is never granted, and existing membership roles are never
  modified. Empty allowed-domain lists disable discovery and auto-join.
- **Admin authorization**: owner/admin memberships are checked on every admin
  operation. Configuration input is revalidated after merges.
- **Error safety**: `SsoError` maps to RFC 9457 problem responses with bounded,
  non-sensitive details. Provider `error` query values are not reflected.
- **URL policy**: admin-supplied issuer and redirect URLs require HTTPS except
  for loopback development hosts. The issuer URL is still an outbound discovery
  target configured by an organization admin; deployments should apply network
  egress allowlists/SSRF policy and trust their organization administrators.

## Audit events

Enable the `audit` feature and call `.with_audit(sink)`. Actions are:

- `sso.connection.create`, `sso.connection.list` (denied attempts),
  `sso.connection.get` (denied attempts)
- `sso.connection.update`, `sso.connection.enable`,
  `sso.connection.disable`, `sso.connection.delete`
- `sso.login.start`, `sso.login.success`, `sso.login.denied`,
  `sso.login.failed`
- `sso.membership.provision`

Events use `AuditActor::User` or `AuditActor::Anonymous`, server-side ids,
organization/connection ids, role names, boolean join flags, and bounded reason
codes. They never include client secrets, state values, authorization codes,
tokens, nonces, PKCE verifiers, or email addresses. Store failures are not
encoded into audit detail.

## SQLx storage and SQL setup

Enable a driver feature, create the fixed tables, and construct the store:

```rust
use sqlx::sqlite::SqlitePoolOptions;
use keldstone_auth_sso::{SqlxSsoStore, setup_sqlite};

let pool = SqlitePoolOptions::new()
    .max_connections(1)
    .connect("sqlite::memory:")
    .await?;
setup_sqlite(&pool).await?;
let store = SqlxSsoStore::new(pool);
```

`setup`/`setup_sqlite`/`setup_postgres`/`setup_mysql` create these fixed tables:

```sql
CREATE TABLE IF NOT EXISTS keldstone_sso_connections (
  id VARCHAR(64) PRIMARY KEY NOT NULL,
  organization_id VARCHAR(64) NOT NULL,
  display_name VARCHAR(128) NOT NULL,
  issuer_url VARCHAR(512) NOT NULL,
  client_id VARCHAR(255) NOT NULL,
  client_secret_ciphertext TEXT,
  client_secret_nonce VARCHAR(64),
  redirect_uri VARCHAR(512) NOT NULL,
  scopes TEXT NOT NULL,
  allowed_email_domains TEXT NOT NULL,
  auto_join BIGINT NOT NULL,
  default_role VARCHAR(16) NOT NULL,
  enabled BIGINT NOT NULL,
  created_at BIGINT NOT NULL,
  updated_at BIGINT NOT NULL,
  config_key VARCHAR(64) NOT NULL UNIQUE
);

CREATE TABLE IF NOT EXISTS keldstone_sso_pending (
  state_hash VARCHAR(64) PRIMARY KEY NOT NULL,
  connection_id VARCHAR(64) NOT NULL,
  organization_id VARCHAR(64) NOT NULL,
  sealed_secret TEXT NOT NULL,
  sealed_nonce VARCHAR(64) NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL
);
```

`config_key` is a SHA-256 key derived from the organization id, issuer URL, and
client id and enforces the unique connection configuration. `state_hash` is the
SHA-256 digest of the raw state and is the primary key, making consumption
single-use. scopes and allowed domains are JSON arrays in text columns;
encrypted secrets and nonces are base64url strings. SQLx store implementations
rewrite `?` placeholders for PostgreSQL and map driver unique violations to
conflicts.

The SQLx pending store purges expired rows before inserting a new pending login
and checks expiry again while consuming. There is no separate background purge
job; start calls clean expired rows. The table can accumulate unexpired
abandoned logins up to the TTL; applications that need a hard row cap should add
one in their database operations or rate-limit starts.

## Multi-instance state requirements

- Use a **shared connection and pending store** (for example `SqlxSsoStore`)
  when more than one process handles requests. Start on one instance and
  callback on another will work with a shared store.
- Configure the **same `ClientSecretCipher` key** on every instance. A key
  rotation is not versioned in this slice; rotating the key requires re-entering
  or re-encrypting client secrets and draining pending logins.
- Use synchronized clocks for pending-state expiry. Expiry is based on the
  injected `keldstone-clock` clock, usually the system clock; deployments should
  use NTP or another shared time source.
- `MemorySsoStore` is bounded, cloneable only in-process, and intended for tests
  or single-process deployments. Its capacities default to 10,000 connections
  and 10,000 pending logins and are configurable with
  `MemorySsoStore::with_capacity`.
- Pending state is short-lived (default ten minutes, clamped to one hour).
  Pending records are one-time and their sealed values are bound to the
  connection and state hash, so a database copy alone does not reveal usable
  PKCE/nonce material without the cipher key.

## SAML

SAML Web SSO is the separate `keldstone-auth-saml` companion capability rather
than an overload of this crate's OIDC provider trait. This crate contains no
SAML assertion parsing, metadata exchange, XML signature verification, or SAML
routes. The OIDC connection model and service API remain the OIDC production
slice; see the [`keldstone-auth-saml` README](../keldstone-auth-saml/README.md)
for the SP-initiated SAML service provider.

## Limitations

- No SCIM provisioning, group/role mapping, or IdP-driven role sync beyond the
  configured default role. SAML Web SSO is in `keldstone-auth-saml`.
- No OIDC discovery caching, key rotation policy, front-channel/back-channel
  logout, token revocation, token storage, or refresh-token use. Only the
  authorization-code login and ID-token claims needed for account resolution are
  implemented.
- No automatic key-version rotation for the client-secret cipher; use one
  stable key per deployment and plan rotation as a re-encryption migration.
- No built-in UI or unauthenticated discovery HTTP route. `discover` and
  `discover_by_email` are service helpers; applications decide how to ask for an
  email/organization and must rate-limit login starts and directory lookups.
- No background expiry job or hard pending-row cap in SQLx beyond TTL/cleanup;
  the memory store has explicit capacities.
- No connection rename of an id and no transfer of linked identities when a
  connection is deleted and recreated with a new id.
- Auto-join does not create invitations, does not change an existing role, and
  does not select the user's active organization.
- The crate does not implement IP/edge rate limiting, CSRF protection for
  application login forms, or SSRF/DNS-egress filtering for administrator
  configured issuer URLs; compose them with the application's existing
  middleware and deployment controls.
- The default provider uses OIDC discovery and the `openidconnect` crate's
  network stack. Tests use an injected fake provider, so they perform no live
  network access.

## Tests

The tests are offline and use an injected fake OIDC provider:

```sh
cargo test -p keldstone-auth-sso
cargo test -p keldstone-auth-sso --all-features
cargo clippy -p keldstone-auth-sso --all-targets -- -D warnings
cargo clippy -p keldstone-auth-sso --all-targets --all-features -- -D warnings
cargo doc -p keldstone-auth-sso --no-deps --features "audit,sqlite"
```

Coverage includes connection CRUD and role authorization, domain discovery and
collisions, input validation, state/nonce/PKCE/expiry/replay checks with a
manual clock, JIT provisioning and existing-role preservation, unverified and
disallowed email rejection, safe auto-linking behavior, cipher round-trips and
secret redaction, bounded memory stores, SQLite round-trips with pending state
shared between two service instances, audit event safety, and route integration
with `AuthService`, sessions, and `OrgService`.
