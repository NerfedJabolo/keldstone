# keldstone-auth-saml

Enterprise per-organization SAML 2.0 Web SSO for Keldstone applications.

`keldstone-auth-saml` adds SP-initiated SAML Web Browser SSO connections on top
of `keldstone-auth-session` accounts and `keldstone-orgs` organizations. Each
connection belongs to one organization and stores validated IdP metadata, SP
entity id, ACS URL, email attribute, allowed email domains, auto-join policy,
and default role. Login uses the HTTP-Redirect binding for `AuthnRequest` and
the HTTP-POST binding for `SAMLResponse`.

The crate is opt-in: the core `keldstone` dependency graph does not change, no
SQL driver or audit sink is enabled by default, and the only SAML protocol
implementation is the pinned `samael` 0.1.0 dependency (`sp` feature only;
`sha1` and `rsa-1-5` are disabled). This crate does not implement XMLDSig,
canonicalization, or SAML parsing itself.

## Features

| Feature | Effect |
| --- | --- |
| default | Bounded memory store, `SamlService`, login/metadata/admin routers, and samael protocol support. |
| `audit` | Safe `keldstone-audit` events for `saml.*` actions; also enables `keldstone-orgs/audit` so applications can attach the same sink to `OrgService`. |
| `sqlx` | Generic `SqlxSamlStore<DB>` and fixed-schema `setup` helpers for SQLx 0.9. |
| `sqlite` | Enables `sqlx/sqlite`, `SqlxSamlStore`, and `setup_sqlite`. |
| `postgres` | Enables `sqlx/postgres` and `setup_postgres`. |
| `mysql` | Enables `sqlx/mysql`, `setup_mysql`, and MySQL RSA support. |

No SQL driver, audit sink, or network access is enabled by default.

## Public API

### Models

- `SamlConnection { id, organization_id, display_name, idp_entity_id,
  idp_sso_url, sp_entity_id, acs_url, allowed_email_domains, auto_join,
  default_role, email_attribute, name_id_format, enabled, created_at,
  updated_at }`.
  This is the public service and API shape. It has no metadata field and is
  serializable as camelCase JSON. `idp_entity_id` and `idp_sso_url` are derived
  from validated IdP metadata.
- `SamlConnectionRecord { connection, idp_metadata_xml }`.
  Store-level shape. The record is not serializable, `Debug` reports only the
  metadata length, and admin routes never return the stored XML.
- `NewSamlConnection`, `UpdateSamlConnection`.
  Create/update inputs. `UpdateSamlConnection` fields are optional; omitted
  fields keep their current value. Enabled state is changed with
  `set_connection_enabled` or the dedicated enable/disable routes rather than
  update. `clear_name_id_format` removes the configured NameID format and cannot
  be combined with a new `name_id_format`.
  `SamlService::create_connection` generates a UUID v4 connection id. Because
  the ACS route contains the connection id, applications that need to embed it
  in `acs_url` can preassign a URL-safe id with
  `SamlService::create_connection_with_id`; the admin create body also accepts
  an optional `id`.
- `PendingSamlLogin`, `SamlStart`, `SamlLogin`, `SamlLoginResponse`.
  Pending records are keyed by the SHA-256 digest of RelayState. `SamlStart`
  exposes the redirect URL, RelayState token, and expected `AuthnRequest` id for
  tests and custom bindings; its `Debug` output is redacted. `SamlLogin` is the
  service result before session issuance and `SamlLoginResponse` is the safe
  callback JSON response.
- `Role` is re-exported from `keldstone-orgs` for `default_role`.

### Service

`SamlService<B, O, S>` where `B: AuthStore`, `O: OrgStore`, and `S: SamlStore`.

```rust
let service = SamlService::new(
    saml_store,      // MemorySamlStore or SqlxSamlStore
    auth,            // Arc<AuthService<B>>
    organizations,   // Arc<OrgService<O>>
)
.with_clock(clock)   // Arc<dyn keldstone_clock::Clock>
.with_pending_ttl(Duration::from_secs(600))
.with_max_clock_skew(Duration::from_secs(180))
.with_require_assertions_signed(false);
```

`with_pending_ttl` clamps the lifetime to one second through one hour.
`with_max_clock_skew` clamps the symmetric SAML timestamp tolerance to zero
through ten minutes. The default skew is 180 seconds.
`with_require_assertions_signed(true)` is an optional stricter policy; it
defaults to `false` because SAML Profiles allows an IdP to sign only the outer
`Response`. SP metadata always advertises `WantAssertionsSigned="true"`.
`with_audit(sink)` is available with the `audit` feature. The service is
cloneable and cheap to share through an `Arc`.

Administration:

- `create_connection(actor_id, NewSamlConnection) -> SamlResult<SamlConnection>`
- `create_connection_with_id(actor_id, connection_id, NewSamlConnection) ->
  SamlResult<SamlConnection>` for an application-chosen id (1 to 64 URL-safe
  characters)
- `list_connections(actor_id, organization_id) -> SamlResult<Vec<SamlConnection>>`
- `get_connection(actor_id, organization_id, connection_id) -> SamlResult<SamlConnection>`
- `update_connection(actor_id, organization_id, connection_id, UpdateSamlConnection) -> SamlResult<SamlConnection>`
- `enable_connection(...)`, `disable_connection(...)`, and
  `set_connection_enabled(..., enabled)`
- `delete_connection(actor_id, organization_id, connection_id) -> SamlResult<()>`
- `metadata_xml(connection_id) -> SamlResult<String>` generates unsigned SP
  metadata and does not require a caller identity.

Every administration method verifies an owner or admin membership in the
organization through `OrgService`; clients' organization and connection ids are
only candidates. Store failures and role checks map to safe
`SamlError`/`ProblemDetails` responses.

Login:

- `start(connection_id) -> SamlResult<SamlStart>` loads the connection, checks
  that it is enabled, rebuilds the samael service provider, derives the IdP
  HTTP-Redirect endpoint at the injected-clock time, creates an unsigned
  `AuthnRequest`, and persists a one-time pending record.
- `complete(connection_id, saml_response, relay_state) -> SamlResult<SamlLogin>`
  consumes the pending state atomically, loads the enabled connection, verifies
  the response with samael, records the assertion id for replay protection,
  validates the signed identity and email policy, resolves the account,
  optionally joins the organization, and returns the login.
- `cleanup_replay() -> SamlResult<usize>` removes expired replay entries using
  the injected clock.

Validation rules:

- The IdP SSO URL and ACS URL must be absolute HTTPS URLs. Plain HTTP is
  accepted only for loopback hosts (`localhost`, loopback IPs) for development.
  URLs with fragments, userinfo, or credentials are rejected.
- The SP entity id must be a valid absolute URI and at most 1,024 characters.
- IdP metadata must be at most 4 MiB, parse as a samael `EntityDescriptor`, carry
  at least one valid signing certificate, and advertise an unexpired
  HTTP-Redirect `SingleSignOnService` at the current injected-clock time.
- Allowed domains are normalized to lowercase and validated as ASCII hostname
  labels. At most 100 domains are accepted. Internationalized domains must be
  supplied in punycode form.
- `default_role` can never be `owner`, and `auto_join` requires at least one
  allowed email domain.
- `email_attribute` must be nonempty and at most 128 characters.
- `name_id_format`, when configured, must be an absolute URI and must not request
  the encrypted NameID format.
- Connections may share an IdP and SP entity id inside one organization; the
  connection id is the routing key.

### Protocol boundary

All protocol parsing and signature checks go through `samael` 0.1.0 with its
`sp` feature. The pinned dependency has default features disabled, so the
legacy SHA-1 and RSA PKCS#1 v1.5 capabilities are not compiled. Each service
provider is built with:

- `want_assertions_signed(true)` (advertised in metadata),
- `enforce_certificate_validity(true)` (IdP certificate `notBefore`/`notAfter`
  are checked at the injected time),
- `SignaturePolicy::default()` (no SHA-1; default minimum RSA modulus size
  2048 bits),
- the configured symmetric `max_clock_skew`,
- no signing credentials and no decryption keys.

The outer `Response` or the `Assertion` must carry at least one verified
signature covering the assertion. Samael rejects a response that is unsigned or
that has no valid signature. If `with_require_assertions_signed(true)` is set,
the assertion itself must also be signed. This crate never calls samael's
system-time convenience methods: the injected `keldstone_clock::Clock` timestamp
is converted to a samael `Timestamp` for `make_authn_request_at` and
`parse_post_response_at`. The request id is passed through
`ExpectedRequest::One`, so unsolicited and IdP-initiated responses are rejected.

Metadata trust is out of band. Samael parses metadata but does not verify an
embedded metadata signature, and this crate never fetches metadata from a URL.
An organization administrator supplies metadata through the authenticated admin
API; treat that input as trusted configuration.

### Routers

`SamlRouter` mounts login and metadata routes under `/auth/saml` by default:

| Method | Path | Notes |
| --- | --- | --- |
| `GET` | `/auth/saml/{connection_id}/start` | Redirects the browser to the IdP with an HTTP-Redirect `SAMLRequest`. |
| `POST` | `/auth/saml/{connection_id}/acs` | Consumes form-urlencoded `SAMLResponse` + `RelayState`, verifies the response, signs into the session, then redirects or returns `SamlLoginResponse`. |
| `GET` | `/auth/saml/{connection_id}/metadata` | Serves unsigned SP metadata XML as `application/samlmetadata+xml; charset=utf-8` with `X-Content-Type-Options: nosniff`. No authentication is required. |

The ACS route is a form-urlencoded body with `SAMLResponse` and optional
`RelayState`; the pending lookup treats RelayState as the opaque one-time token.
`SamlRouter::success_redirect(..)` is fixed at router construction time and is
never derived from RelayState or any request value. The start, ACS, and metadata
routes must not be wrapped in an authentication middleware. ACS login requires
the application's session middleware (`keldstone::sessions::Sessions`), and
admin routes require `keldstone-auth-session`'s layer to populate `CurrentUser`.

`SamlAdminRouter` mounts management routes under `/auth/saml/admin`:

- `POST /organizations/{organization_id}/connections`
- `GET /organizations/{organization_id}/connections`
- `GET /organizations/{organization_id}/connections/{connection_id}`
- `PATCH /organizations/{organization_id}/connections/{connection_id}`
- `POST /organizations/{organization_id}/connections/{connection_id}/enable`
- `POST /organizations/{organization_id}/connections/{connection_id}/disable`
- `DELETE /organizations/{organization_id}/connections/{connection_id}`

Admin routes return `401` when `CurrentUser` is missing and `403` for a member
without owner/admin rights. Responses never include stored IdP metadata XML.
Create and update bodies accept write-only `idpMetadataXml`; update also accepts
`clearNameIdFormat`. The create body defaults `enabled` to `true`,
`defaultRole` to `member`, and `emailAttribute` to `email`.

The metadata route is also available for disabled connections so an
administrator can configure the IdP before enabling login. Unknown connection
ids return `404`.

### Organization deletion protection

`SamlOrganizationDeletionGuard` implements
`keldstone_orgs::OrganizationDeletionGuard`. Register it with
`OrgService::with_deletion_guard` so deleting an organization is vetoed while
its SAML connections still exist:

```rust
let organizations = organizations.with_deletion_guard(
    SamlOrganizationDeletionGuard::new(Arc::clone(&saml_store)),
);
```

Delete the organization's connections first, then delete the organization.
Pending logins expire within an hour and replay entries expire with their
assertion deadlines; those short-lived records do not block deletion.

## Account and organization integration

The signed identity resolves through
`AuthService::external_login("saml:{connection_id}", subject, Some(email), true)`
only after the response and signature checks pass. New account creation and
linking of an existing unlinked email follow
`AuthConfig::allow_external_registration` and
`AuthConfig::auto_link_verified_email`; this crate does not silently link an
existing account by email. Identity namespaces are connection-scoped, so
preserve connection ids when stable links matter.

The verified assertion must contain a nonempty `NameID` and the configured email
attribute. The email attribute is required, must contain exactly one distinct
valid email value, is at most 320 bytes, and its domain must be allowed when the
connection has an allowlist. The email is treated as verified only because a
verified signature covers the assertion. Missing, invalid, ambiguous, or
malformed values are rejected.

If `auto_join` is enabled and the verified email domain is in the connection's
allowed list, the service calls
`OrgService::provision_membership(organization_id, user_id, default_role)`. The
first login creates the membership; later logins return it unchanged. The
configured default role never changes an existing role, and the owner role is
rejected. Membership creation does not change the user's active organization.

## Security model

- **SP-initiated only**: `InResponseTo` is checked against the request id stored
  in the one-time pending record, so unsolicited and IdP-initiated responses are
  rejected. There is no SLO, artifact binding, ECP, or remote metadata fetch.
- **State binding**: RelayState is 256 random bits (43 URL-safe characters), only
  its SHA-256 digest reaches the store, pending records are consumed atomically
  once, and the route connection id, organization id, and enabled state are
  re-checked. Pending records expire using the injected clock.
- **Signature and time checks**: samael verifies XMLDSig, issuer, audience,
  destination, recipient, subject confirmation, status, and assertion
  validity. The service never exposes samael error details. Default signature
  policy excludes SHA-1 and enforces the default RSA size. Response verification
  uses the injected clock and a configurable symmetric clock skew.
- **Replay protection**: every verified assertion id is inserted atomically
  before account resolution and rejected if it is already unexpired. Rejections
  consume the assertion id too. Expired replay entries are purged on insertion
  and by `cleanup_replay`.
- **No encrypted assertions**: no decryption keys are configured, so samael
  rejects encrypted assertions. This crate does not implement XML-Enc.
- **No AuthnRequest signing**: no signing credentials are configured, so
  AuthnRequests are unsigned. Metadata advertises `AuthnRequestsSigned="false"`.
- **Redaction**: metadata XML, request ids, RelayState values, SAMLResponse
  bytes, and assertion payloads are not included in public models, admin
  responses, or audit events. `SamlStart` and pending records redact sensitive
  fields from `Debug`; the store record reports metadata only as a length.
- **Admin authorization**: owner/admin memberships are checked on every admin
  operation. Configuration input is revalidated after merges, and replacement
  metadata is revalidated at the current injected-clock time.
- **URL policy**: admin-supplied ACS and IdP metadata SSO URLs require HTTPS
  except for loopback development hosts. Metadata is never fetched, but
  administrators are trusted to supply IdP endpoints.

## Audit events

Enable the `audit` feature and call `.with_audit(sink)`. Actions are:

- `saml.connection.create`, `saml.connection.list` (denied attempts),
  `saml.connection.get` (denied attempts)
- `saml.connection.update`, `saml.connection.enable`,
  `saml.connection.disable`, `saml.connection.delete`
- `saml.login.start`, `saml.login.success`, `saml.login.denied`,
  `saml.login.failed`
- `saml.membership.provision`

Events use `AuditActor::User` or `AuditActor::Anonymous`, server-side ids,
organization/connection ids, role names, boolean join flags, and bounded reason
codes. They never include IdP metadata XML, SAMLResponse, RelayState, request or
assertion ids, email addresses, subjects, or other assertion payloads.

## SQLx storage and SQL setup

Enable a driver feature, create the fixed tables, and construct the store:

```rust
use sqlx::sqlite::SqlitePoolOptions;
use keldstone_auth_saml::{SqlxSamlStore, setup_sqlite};

let pool = SqlitePoolOptions::new()
    .max_connections(1)
    .connect("sqlite::memory:")
    .await?;
setup_sqlite(&pool).await?;
let store = SqlxSamlStore::new(pool);
```

`setup`/`setup_sqlite`/`setup_postgres`/`setup_mysql` create these fixed tables
(MySQL uses `LONGTEXT` for `idp_metadata_xml` so the full metadata bound is
representable):

```sql
CREATE TABLE IF NOT EXISTS keldstone_saml_connections (
  id VARCHAR(64) PRIMARY KEY NOT NULL,
  organization_id VARCHAR(64) NOT NULL,
  display_name VARCHAR(128) NOT NULL,
  idp_entity_id VARCHAR(1024) NOT NULL,
  idp_sso_url VARCHAR(512) NOT NULL,
  sp_entity_id VARCHAR(1024) NOT NULL,
  acs_url VARCHAR(512) NOT NULL,
  allowed_email_domains TEXT NOT NULL,
  auto_join BIGINT NOT NULL,
  default_role VARCHAR(16) NOT NULL,
  email_attribute VARCHAR(128) NOT NULL,
  name_id_format VARCHAR(256),
  enabled BIGINT NOT NULL,
  created_at BIGINT NOT NULL,
  updated_at BIGINT NOT NULL,
  idp_metadata_xml TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS keldstone_saml_pending (
  state_hash VARCHAR(64) PRIMARY KEY NOT NULL,
  connection_id VARCHAR(64) NOT NULL,
  organization_id VARCHAR(64) NOT NULL,
  request_id VARCHAR(256) NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS keldstone_saml_replay (
  assertion_id VARCHAR(256) PRIMARY KEY NOT NULL,
  expires_at BIGINT NOT NULL
);
```

`state_hash` is the SHA-256 digest of RelayState and is the primary key, making
consumption single-use. Allowed domains are a JSON array in a text column.
Pending inserts purge expired rows before inserting; consume checks expiry again
and deletes conditionally so only one concurrent ACS request receives the
record. Replay insertion relies on the assertion-id primary key, so concurrent
callbacks can record a given assertion at most once. SQLx store implementations
rewrite `?` placeholders for PostgreSQL and map driver unique violations to
conflicts or duplicate-replay signals.

The SQLx pending table has no hard row cap beyond the pending TTL and purge on
start; applications that need a hard cap should add one or rate-limit starts.
Replay rows expire and are purged on insertion and cleanup.

## Multi-instance state requirements

- Use a **shared connection, pending, and replay store** (for example
  `SqlxSamlStore`) when more than one process handles requests. Start on one
  instance and ACS on another works with a shared store.
- Use synchronized clocks for pending-state, metadata, and assertion expiry.
  Expiry is based on the injected `keldstone-clock` clock, usually the system
  clock; deployments should use NTP or another shared time source.
- `MemorySamlStore` is bounded, cloneable only in-process, and intended for
  tests or single-process deployments. Its capacities default to 10,000
  connections, 10,000 pending logins, and 100,000 replay entries and are
  configurable with `MemorySamlStore::with_capacity`. Reaching capacity returns
  a conflict error and never evicts live state.
- Pending state is short-lived (default ten minutes, clamped to one hour).

## Body limits and deployment

The ACS route accepts form-urlencoded bodies. The crate enables the
`keldstone/form` feature for its own dependency, but the application still
controls the HTTP request-body limit. The Keldstone default is 1 MiB. Samael
accepts decoded SAML XML up to 4 MiB (`MAX_RESPONSE_XML_BYTES`); its base64 form
is `MAX_RESPONSE_BASE64_BYTES` bytes before form-urlencoding expansion. Typical
signed responses are far smaller. Raise the request-body limit if the
deployment must accept the full samael bound.

SP metadata served by this crate is unsigned and advertises only the HTTP-POST
ACS. It carries no SP signing or decryption keys because this crate does not
sign AuthnRequests or decrypt assertions.

## Limitations

- No IdP-initiated SSO, single logout, artifact binding, ECP, or remote
  metadata URL fetching.
- No encrypted assertion or encrypted NameID support; such messages are
  rejected.
- No SP-signed AuthnRequests or SP signing/decryption keys in metadata.
- No attribute, group, or role mapping beyond the configured email attribute,
  allowed email domains, auto-join, and default role. No IdP-driven role sync.
- No SAML metadata signature verification. Metadata is trusted from the
  authenticated admin API and is parsed, not fetched.
- No background pending purge or hard SQLx pending-row cap; cleanup is
  on-insert and consumption for pending and on-insert/`cleanup_replay` for
  replay.
- No built-in UI, login discovery route, or automatic connection-id generation
  of ACS URLs. Applications that route ACS by connection id should supply the
  connection id when creating the connection or update the ACS URL afterwards.
- The service provider is rebuilt from stored metadata on each start and ACS
  request; metadata is not cached. Rate-limit the public start/ACS endpoints and
  keep metadata within the documented bound.
- No IP/edge rate limiting or SSRF filters for administrator-configured
  endpoints. Metadata is never fetched by this crate, and the ACS endpoint only
  verifies signed responses against the stored IdP metadata.
- No fuzz target in this crate slice. A service-level fuzz harness would need
  workspace fuzz-target changes outside the crate; the protocol parser itself
  remains samael's bounded, separately tested implementation.

## Tests and verification

Tests are offline and deterministic. They use samael's IdP API to generate a
valid signed Response/Assertion and a manual `ManualClock` instead of wall time.
SQLite tests use an in-memory SQLite pool. No test performs network access.

Run the focused feature matrix:

```sh
cargo test -p keldstone-auth-saml
cargo test -p keldstone-auth-saml --no-default-features
cargo test -p keldstone-auth-saml --all-features
cargo test -p keldstone-auth-saml --no-default-features --features sqlx,sqlite
cargo test -p keldstone-auth-saml --no-default-features --features audit
cargo clippy -p keldstone-auth-saml --all-targets --all-features -- -D warnings
cargo doc -p keldstone-auth-saml --no-deps --features "audit,sqlite"
```

Coverage includes successful SP-initiated login, signed-Response-only and
signed-Assertion-only acceptance, optional strict assertion signing, unsigned
response rejection, bad signatures, malformed and oversized responses,
Issuer/Audience/Destination/Recipient mismatches, wrong/unsolicited
`InResponseTo`, expired and not-yet-valid assertions, clock boundaries,
RelayState state replay and assertion-id replay, missing/invalid/expired states,
connection mismatch, disabled connections, pending organization mismatch,
domain and email-attribute rules, NameID format enforcement, account creation
and auto-linking policy, auto-join and owner-role denial, existing-membership
preservation, metadata validation/import/generation and metadata expiry,
admin authorization, audit redaction, bounded memory-store behavior, SQLite
memory parity, SQLite pending state shared across service instances, and
organization-deletion guard behavior.
