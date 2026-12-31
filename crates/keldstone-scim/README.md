# keldstone-scim

Optional SCIM 2.0 inbound provisioning for Keldstone organizations.

This companion crate adds an organization-scoped SCIM 2.0 server backed by
`keldstone-auth-session` accounts, `keldstone-orgs` memberships, and a SCIM
persistence store. It is deliberately separate from `keldstone` so applications
that do not need SCIM keep a lean dependency graph.

## Features

| Feature | Effect |
| --- | --- |
| default | Bounded memory store, service, SCIM router, and token administration router. |
| `audit` | Safe `keldstone-audit` events for token, authentication, user, group, and role operations. |
| `sqlx` | Generic `SqlxScimStore<DB>` and the fixed-schema `setup` helper. |
| `sqlite` | Enables `sqlx/sqlite`, `SqlxScimStore`, and `setup_sqlite`. |
| `postgres` | Enables `sqlx/postgres`, `SqlxScimStore`, and `setup_postgres`. |
| `mysql` | Enables `sqlx/mysql`, `SqlxScimStore`, and `setup_mysql`. |

No SQL driver, audit sink, or SMTP/SAML dependency is enabled by default.

## Overview

- **SCIM base URL**: `/scim/v2` by default (configurable with
  `ScimRouter::prefix`). Set `.base_url("https://api.example.com/scim/v2")` so
  resource `meta.location` and group member `$ref` values are absolute.
- **Token administration API**: `/scim/admin` by default. It requires the
  application's `keldstone-auth-session` `CurrentUser` extension and an
  organization owner or admin membership.
- **Bearer authentication**: every `/scim/v2` endpoint, including discovery,
  requires `Authorization: Bearer <raw token>`.
- **Organization scoping**: a token is bound to exactly one organization. It
  cannot read, create, update, or delete another organization's SCIM
  resources.
- **Content types**: SCIM success and error responses use
  `application/scim+json`. Request bodies are parsed as JSON regardless of the
  declared JSON media type.
- **Attribute names**: SCIM resource attribute names, nested attributes, and
  PATCH paths are matched case-insensitively (RFC 7643 section 2.1), so
  unsupported `password` provisioning is rejected in any letter case.
- **Identity model**: SCIM users map to passwordless accounts in the
  application's `keldstone-auth-session` store. SCIM groups map to stored groups
  and, optionally, to organization roles through an explicit role mapping.

There is no SAML integration, no outbound SCIM client, and no outbound
deprovisioning callback in this slice.

## Quick start

```rust,no_run
use std::sync::Arc;

use keldstone::App;
use keldstone::cookies::CookieManager;
use keldstone::sessions::{Key, MemorySessionStore, SessionStore, Sessions};
use keldstone_auth_session::{AuthRouter, AuthService, MemoryAuthStore};
use keldstone_orgs::{MemoryOrgStore, OrgService};
use keldstone_scim::{
    MemoryScimStore, ScimAdminRouter, ScimConfig, ScimRoleMapping, ScimRouter, ScimService,
};

async fn example() -> Result<(), Box<dyn std::error::Error>> {
let session_store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
let auth = Arc::new(
    AuthService::new(MemoryAuthStore::new()).with_session_store(session_store.clone()),
);
let sessions = Sessions::new(session_store, Key::from(&[7_u8; 64])).secure(true);
let auth_router = AuthRouter::new(Arc::clone(&auth));

let organizations = Arc::new(OrgService::new(MemoryOrgStore::new()));
let scim = Arc::new(
    ScimService::new(MemoryScimStore::new(), Arc::clone(&auth), Arc::clone(&organizations))
        .with_config(
            ScimConfig::new().with_role_mapping(
                ScimRoleMapping::new()
                    .admin_group("Admins")
                    .member_group("Members"),
            ),
        ),
);

let mut app = App::new(())
    .layer(CookieManager::new())
    .layer(sessions)
    .layer(auth_router.layer());
auth_router.mount(&mut app)?;

// The application's session AuthLayer supplies CurrentUser to the admin
// router. The SCIM router authenticates its own bearer tokens.
ScimRouter::new(Arc::clone(&scim))
    .base_url("https://api.example.com/scim/v2")
    .mount(&mut app)?;
ScimAdminRouter::new(Arc::clone(&scim)).mount(&mut app)?;
Ok(())
}
```

`ScimService::new` takes the application's `Arc<AuthService<B>>`,
`Arc<OrgService<O>>`, and a `ScimStore` implementation. Use the same auth and
organization stores that serve the rest of the application so provisioned
accounts and memberships are immediately visible to login, organization
guards, and admin APIs.

## Token management

Tokens are issued per organization by an owner or admin.

| Method | Path | Notes |
| --- | --- | --- |
| `GET` | `/scim/admin/organizations/{organization_id}/tokens` | List token metadata. Secrets are never returned. |
| `POST` | `/scim/admin/organizations/{organization_id}/tokens` | Body `{ "name": "Okta" }` (optional; defaults to `SCIM token`). Returns the raw token once. |
| `POST` | `/scim/admin/organizations/{organization_id}/tokens/{token_id}/rotate` | Atomically replaces the secret and returns a new raw token once. The old secret stops working immediately. |
| `DELETE` | `/scim/admin/organizations/{organization_id}/tokens/{token_id}` | Revokes a token. Revocation is idempotent. |

These routes read `CurrentUser`; an unauthenticated request is `401`, and a
member, non-member, or other unauthorized actor is `403`. The same operations
are available on `ScimService` directly:

The administration routes change authentication credentials and are
session-authenticated. Apply the application's CSRF policy to them as you
would to any other cookie-authenticated admin route.

```rust,no_run
let issued = scim
    .issue_token("owner-user-id", "organization-id", "Okta")
    .await?;
// `issued.raw_token` is shown once. Deliver it over a secure channel, then
// discard it. `issued.token` contains only public metadata.
let _raw = issued.raw_token;
```

Raw tokens have the form `rscim_<token-id>.<secret>` and carry a 64-hex-character
secret derived from two random UUIDv4 values. Only a hex SHA-256 digest of the
secret is persisted; the raw token is redacted from `Debug` output, list
responses, and audit events. Verification compares digests in constant time
using `subtle`. Tokens do not expire automatically; rotate or revoke them.

Example:

```bash
# After signing in as an organization owner/admin and creating an organization:
curl -X POST \
  -H 'Content-Type: application/scim+json' \
  -H 'Cookie: session=...' \
  -d '{"name":"Okta"}' \
  https://api.example.com/scim/admin/organizations/ORG_ID/tokens

# The response contains {"token": {...}, "rawToken": "rscim_..."} once.
export SCIM_TOKEN='rscim_...'

curl -H "Authorization: Bearer $SCIM_TOKEN" \
  -H 'Accept: application/scim+json' \
  https://api.example.com/scim/v2/ServiceProviderConfig

curl -X POST \
  -H "Authorization: Bearer $SCIM_TOKEN" \
  -H 'Content-Type: application/scim+json' \
  -d '{
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
        "userName": "alice@example.com",
        "displayName": "Alice Example",
        "emails": [{"value": "alice@example.com", "primary": true}],
        "active": true
      }' \
  https://api.example.com/scim/v2/Users
```

## Endpoints

| Method | Path | Notes |
| --- | --- | --- |
| `GET` | `/scim/v2/ServiceProviderConfig` | Discovery document. |
| `GET` | `/scim/v2/ResourceTypes` | `User` and `Group` resource types. |
| `GET` | `/scim/v2/Schemas` | Supported core `User` and `Group` schemas. |
| `POST` | `/scim/v2/Users` | Create/provision a user. `201` with `Location`. |
| `GET` | `/scim/v2/Users` | List/filter/paginate users. |
| `GET` | `/scim/v2/Users/{id}` | Get one user. |
| `PUT` | `/scim/v2/Users/{id}` | Replace a user. |
| `PATCH` | `/scim/v2/Users/{id}` | Apply supported PatchOp operations. |
| `DELETE` | `/scim/v2/Users/{id}` | Deprovision the user mapping and organization access. |
| `POST` | `/scim/v2/Groups` | Create a group. `201` with `Location`. |
| `GET` | `/scim/v2/Groups` | List/filter/paginate groups. |
| `GET` | `/scim/v2/Groups/{id}` | Get one group. |
| `PUT` | `/scim/v2/Groups/{id}` | Replace a group and member set. |
| `PATCH` | `/scim/v2/Groups/{id}` | Apply supported PatchOp operations. |
| `DELETE` | `/scim/v2/Groups/{id}` | Delete a group and reconcile roles. |

Discovery endpoints require the same bearer token as resource endpoints. Some
identity providers probe `ServiceProviderConfig` before storing a token; those
providers must be given the token first or their probe will receive `401`.

List endpoints support `startIndex` (one-based, default 1), `count` (clamped
to `ScimConfig::with_max_results`, default 100), and one equality filter:

- Users: `userName eq "value"` (case-insensitive), `externalId eq "value"`,
  `id eq "value"`.
- Groups: `displayName eq "value"` (case-insensitive), `externalId eq "value"`,
  `id eq "value"`, `members.value eq "value"`, or
  `members[value eq "value"]`.

Filters are single `eq` comparisons. `and`, `or`, `co`, `sw`, and other
operators return `400` with `scimType: "invalidFilter"`. Values must be quoted
JSON strings.

SCIM errors use the RFC 7644 `Error` resource:

```json
{
  "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
  "detail": "userName already exists",
  "status": "409",
  "scimType": "uniqueness"
}
```

Status codes include `400` (`invalidFilter`, `invalidPath`, `invalidValue`,
`invalidSyntax`), `401` for missing/invalid bearer credentials, `403` for
unauthorized token-administration callers, `404` for missing resources, and
`409` for uniqueness conflicts and owner-protection conflicts.

## PATCH

Both path-scoped and pathless operation objects are accepted:

```json
{
  "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
  "Operations": [
    {"op": "replace", "path": "active", "value": false},
    {"op": "replace", "path": "displayName", "value": "Alice Example"},
    {"op": "add", "path": "members", "value": [{"value": "user-scim-id"}]}
  ]
}
```

Supported user paths: `active`, `displayName`, `externalId`, `userName`,
`name`, `name.formatted`, `name.givenName`, `name.familyName`. Supported group
paths: `displayName`, `externalId`, `members`. Group `members` supports `add`,
`replace`, `remove` (with a value array or with
`members[value eq "..."]`), and a path-only remove that clears all members.
Pathless `replace`/`add` object values are expanded for the supported
attributes. Unknown explicit paths return `400` with
`scimType: "invalidPath"`. `password` is never accepted and returns
`invalidValue`.

## User provisioning

Creating an active user:

1. Validates `userName`, an email address from the primary `emails` entry (or
   an email-shaped `userName`), `displayName`, `name` components, and
   `externalId`.
2. Reuses an existing auth account with the same normalized email, if one
   exists; otherwise creates an account in the auth store with
   `password_hash = None`.
3. Marks the email verified when `ScimConfig::with_email_verification(true)`
   is in effect (the default). SCIM tokens are issued by organization owners
   and admins, so provisioning is treated as a trusted email assertion.
4. Provisions organization membership through
   `OrgService::provision_membership(organization_id, user_id, default_role)`.
   The default role is `member` unless configured otherwise.

SCIM maintains its own user mapping (`keldstone_scim_users`) with the SCIM id,
auth user id, original `userName`, primary email, externalId, displayName,
name components, active flag, and SCIM-managed role state. `displayName` and
name components are not fields in the existing `keldstone-auth-session` model.
Reusing an existing account by email grants that account membership in the
token's organization without the account owner confirming the link; SCIM
tokens are therefore highly privileged organization credentials.

The email address of the auth account is immutable through SCIM. A `PUT` or
`PATCH` that tries to change it returns `400 invalidValue`. `userName`,
`displayName`, `externalId`, name components, and `active` can change.

### Password behavior

SCIM cannot set, change, or clear a password:

- `password` (in any letter case) on user create/replace and `PATCH` is
  explicitly rejected.
- New SCIM users are created with no password hash, so password login fails.

The application still owns the auth-session configuration. If the application
mounts auth-session password-recovery or magic-link routes, those flows can
authenticate an account by email or set a password for it; this crate does not
change that behavior. For strict SSO-only login, combine this integration with
application auth policy or avoid enabling those flows for SCIM-managed
accounts. See Limitations.

### `active` and deletion

`active: false` (create, replace, or PATCH):

- revokes all auth sessions and remember-me tokens for the auth account;
- removes the user's organization membership unless the membership is
  `owner` (owner memberships are deliberately preserved);
- clears the SCIM-managed role state;
- keeps the SCIM user mapping and SCIM group memberships so the mapping can be
  reactivated.

Session invalidation calls `AuthService::revoke_all_sessions`. Install the
application's session store on `AuthService` with `with_session_store` (as in
the quick start) so server-side sessions are deleted rather than only removed
from the auth session index.

`active: true` reactivates the mapping and reconciles membership and
organization role from configured groups and the default role.

`DELETE /Users/{id}`:

- revokes all sessions;
- removes a non-owner organization membership;
- removes the user from all SCIM groups;
- deletes the SCIM mapping.

SCIM never deletes an organization owner: a `DELETE` for a mapped owner
returns `409 Conflict` and makes no changes. The global auth account is
retained because it can be shared with other organizations and the
auth-session store exposes no account-deletion API.

## Group provisioning and role mapping

Groups are stored in `keldstone_scim_groups` and
`keldstone_scim_group_members`. Members must be SCIM users in the same
organization. Group display names are unique per organization
(case-insensitive); externalId values are unique per organization.

Role mapping is explicit and opt-in:

```rust
use keldstone_scim::{ScimConfig, ScimRoleMapping};

let config = ScimConfig::new()
    .with_role_mapping(
        ScimRoleMapping::new()
            .admin_group("Admins")          // matches group display name or id
            .member_group("Members")
            .admin_group("group-uuid-here"),
    )
    // Optional. `None` means SCIM grants a role only through mapped groups.
    .with_default_role(Some(keldstone_scim::ScimProvisioningRole::Member));
```

- A selector matches a group id or display name, case-insensitively.
- A user in an admin group gets `admin`; a user in a member group gets
  `member`. If a user is in both, the more privileged mapped role wins.
- A user in no mapped group gets `ScimConfig::default_role` (default
  `member`).
- SCIM can only represent `admin` and `member`
  (`ScimProvisioningRole`). There is no API by which SCIM can grant `owner`.
- Owner memberships are never changed, demoted, removed, or targeted by role
  reconciliation. The last-owner invariant therefore cannot be violated by
  SCIM group changes, deactivation, or deletion.

When a group is created, replaced, patched, renamed, or deleted, the service
reconciles organization roles for the union of old and new members. It records
the role it last applied on the user mapping. If an owner or admin changes a
membership role outside SCIM, the mismatch is detected on the next
reconciliation and SCIM stops managing that membership instead of overwriting
the organization's decision. Promotion of a pre-existing `member` membership
through an admin group is tracked. If `default_role` is `None`, a membership
created or role-changed by SCIM is removed when the user no longer matches any
mapped group; only non-owner memberships are ever removed.

SCIM group membership is about roles and does not remove an organization
membership on group removal when a default role is configured; the member
falls back to that role.

## Persistence

### Memory

`MemoryScimStore` is bounded and cloneable for tests and single-process
applications. Tokens, users, and groups are capped separately at 10,000 by
default; `MemoryScimStore::with_capacity` sets a bound from 1 to 100,000.
Reaching capacity returns a conflict instead of evicting live records.

### SQLx

Enable one of `sqlite`, `postgres`, or `mysql`, create the fixed tables, and
use `SqlxScimStore`:

```rust,no_run
keldstone_auth_sqlx::setup(&pool).await?;
keldstone_orgs::setup(&pool).await?;
keldstone_scim::setup_sqlite(&pool).await?;

let auth = Arc::new(AuthService::new(SqlxAuthStore::new(pool.clone())));
let organizations = Arc::new(OrgService::new(SqlxOrgStore::new(pool.clone())));
let scim = Arc::new(ScimService::new(
    SqlxScimStore::new(pool),
    auth,
    organizations,
));
```

The setup helpers use `CREATE TABLE IF NOT EXISTS` and are idempotent.
`setup::<DB>(&pool)` is generic over SQLx databases; `setup_sqlite`,
`setup_postgres`, and `setup_mysql` are driver-specific aliases.

Tables:

- `keldstone_scim_tokens(id PK, organization_id, name, secret_hash UNIQUE,
  created_by, created_at, rotated_at, revoked_at)`
- `keldstone_scim_users(id PK, organization_id, auth_user_id, user_name,
  user_name_lower, email, external_id, display_name, formatted_name,
  given_name, family_name, active, managed_role, created_at, updated_at,
  UNIQUE(organization_id, user_name_lower),
  UNIQUE(organization_id, auth_user_id),
  UNIQUE(organization_id, email),
  UNIQUE(organization_id, external_id))`
- `keldstone_scim_groups(id PK, organization_id, display_name,
  display_name_lower, external_id, created_at, updated_at,
  UNIQUE(organization_id, display_name_lower),
  UNIQUE(organization_id, external_id))`
- `keldstone_scim_group_members(group_id, user_id, PRIMARY KEY(group_id,
  user_id))`

Timestamps are Unix seconds as `BIGINT`; booleans are `BIGINT` 0/1. Token
secrets are stored only as hex SHA-256 digests. Rotation updates the active
row's digest and `rotated_at` atomically; revocation uses `COALESCE` so
repeated revocations keep the first revocation time. The service enforces
organization scoping and member existence; the schema intentionally uses
portable unique constraints rather than cross-driver foreign keys.

## Audit events

Enable `audit` and call `ScimService::with_audit`:

```rust,no_run
use keldstone_audit::MemoryAuditSink;
use keldstone_scim::ScimService;

let sink = MemoryAuditSink::new(10_000);
let scim = ScimService::new(store, auth, organizations).with_audit(sink);
```

Audit actions include:

- `scim.token.issue`, `scim.token.rotate`, `scim.token.revoke`
- `scim.auth` (denied/failure)
- `scim.user.create`, `scim.user.replace`, `scim.user.patch`,
  `scim.user.delete`
- `scim.group.create`, `scim.group.replace`, `scim.group.patch`,
  `scim.group.delete`
- `scim.membership.provision`, `scim.membership.role_change`,
  `scim.membership.remove`

Events carry server-side ids, organization id, SCIM user id, role names, and
outcomes. They never include raw tokens, token secret hashes, email addresses,
userNames, display names, passwords, or request bodies. Token administration
events are attributed to the admin user; SCIM provisioning events are
attributed to the SCIM token id as an API-key-style audit actor. Failed bearer
authentication is attributed to an anonymous actor.

## Clocks and determinism

Pass `ScimService::with_clock(Arc<dyn Clock>)` (and the same clock to
`AuthService`/`OrgService` if desired) to make token timestamps, user/group
`created`/`modified` values, and role-related operations deterministic in
tests. SCIM timestamps are Unix seconds from that clock and are rendered as
UTC RFC 3339 in resource metadata.

## Limitations

- No SAML, no SCIM service-provider/client outbound provisioning, and no
  deprovisioning callbacks. This is an inbound SCIM server slice only.
- Bulk operations, sorting, ETag/versioning, `attributes`/
  `excludedAttributes` projection, and compound filters are not implemented.
  Unsupported filters return a clear `invalidFilter` error; unknown query
  parameters are ignored.
- Discovery endpoints require bearer authentication, so a provider that probes
  them before token delivery receives `401`.
- SCIM tokens are organization-wide credentials with no fine-grained scopes
  and no automatic expiry. Rotate/revoke them administratively.
- Users: the auth account email cannot be changed through SCIM; display names
  and name components are stored only in the SCIM mapping; the global auth
  account is not deleted; passwords cannot be set through SCIM. Only the
  primary email address is persisted; additional email addresses and other
  identity attributes are ignored. Unknown attributes on create/replace are
  ignored, while an explicit unsupported PATCH path is rejected.
- `active=false` and `DELETE` revoke sessions and non-owner organization
  membership, but auth-session has no account-disable flag. Application-level
  password-recovery or magic-link flows remain governed by the application's
  auth configuration and are not disabled by SCIM. If strict single sign-on
  is required, configure auth-session accordingly. SCIM never modifies owner
  memberships, so deactivating/deleting a mapped owner leaves that owner's
  organization access intact (deletion returns `409`).
- User mappings, `active`, membership removal, and deletion are scoped to the
  token's organization. Session revocation is account-wide because
  auth-session sessions are not organization-scoped. When one auth account is
  provisioned into several organizations, manage it consistently in each.
- The last-owner and owner authority invariants are preserved by never
  modifying owner memberships. Non-owner membership removal uses the
  organization store's removal API because `OrgService::remove_member`
  requires a human actor; SCIM records its own audit events for those, while
  roles provisioned through `OrgService::provision_membership` also follow the
  organization service's audit configuration.
- The in-memory store is bounded but not durable. The SQLx schema is portable
  and tested offline with SQLite; PostgreSQL and MySQL compile and use the
  same fixed tables, but the bundled offline tests do not run those servers.
- No SCIM `groups` attribute is included in User resources.

## Tests

```bash
cargo test -p keldstone-scim
cargo test -p keldstone-scim --features "audit,sqlite"
cargo clippy -p keldstone-scim --all-targets --features "audit,sqlite" -- -D warnings
cargo doc -p keldstone-scim --no-deps --features "audit,sqlite"
```

The tests cover token authentication/scoping/rotation/revocation, discovery,
Users CRUD/filter/pagination/PUT/PATCH, `active=false` session revocation,
email and uniqueness conflicts, Groups CRUD and membership, role mapping
(including owner protection), safe audit output, and the SQLite store
round-trip.
