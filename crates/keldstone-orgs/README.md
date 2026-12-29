# keldstone-orgs

Optional organizations, memberships, roles, email invitations, active
organization selection, and organization lifecycle operations for Keldstone
applications.

The crate is deliberately separate from `keldstone` and `keldstone-auth-session`:
accounts and sessions stay in `keldstone-auth-session`, while this crate owns the
organization domain and builds on `keldstone_auth_session::CurrentUser`.

## Features

| Feature | Effect |
| --- | --- |
| default | Memory store, service, router, context middleware, and role guards. |
| `audit` | Safe `keldstone-audit` events for organization, invitation, membership, role, and active-organization actions. |
| `sqlx` | Generic `SqlxOrgStore<DB>` and the fixed-schema `setup` helper. |
| `sqlite` | Enables `sqlx/sqlite`, `SqlxOrgStore`, and `setup_sqlite`. |
| `postgres` | Enables `sqlx/postgres`, `SqlxOrgStore`, and `setup_postgres`. |
| `mysql` | Enables `sqlx/mysql`, `SqlxOrgStore`, and `setup_mysql`. |
| `tenancy` | Adds `OrganizationContext::tenant_id`, `tenancy_tenant`, and `OrganizationTenantResolver` for `keldstone-tenancy`. |

`keldstone-orgs` does not enable any SQL driver, audit sink, or tenancy policy by
default.

## Domain model

- `Organization { id, name, created_at, updated_at }`
- `Membership { organization_id, user_id, role, created_at, updated_at }`
- `Role` = `owner` | `admin` | `member`
- `Invitation { id, organization_id, email, role, invited_by, created_at, expires_at, accepted_at, accepted_by, revoked_at }`
- `ActiveOrganization { user_id, organization_id, selected_at }`
- `OwnershipTransfer { organization_id, previous_owner, new_owner }` — returned
  by a successful ownership transfer.
- `NewInvitation { invitation, token }` — the one-time raw token wrapper.
- `InvitationRecord { invitation, token_hash }` — the store shape; only the
  SHA-256 digest is persisted.

Ids are UUID strings and timestamps are Unix seconds. API models use camelCase
JSON fields; roles use the lowercase names above.

## Roles and authorization

Role policy is enforced by `OrgService` and mirrored by `Role` helpers:

- **Member**: can read organizations/members and leave. Cannot invite, remove
  other members, list invitations, or change roles.
- **Admin**: can invite members, remove members, list invitations, and revoke
  member invitations, and rename their organization. Cannot invite admins or
  owners, remove admins/owners, revoke admin invitations, change roles, delete
  the organization, or transfer ownership.
- **Owner**: full membership control. Only an owner can change roles,
  including granting `owner` to another member, delete the organization, or
  transfer ownership.
- Invitations can only grant `admin` or `member`; the owner role can never be
  invited. An owner can invite an admin, an admin can invite only a member, and
  a member cannot invite.
- The last owner cannot be demoted, removed, or leave. Promote another member
  to owner first.
- Self-removal (leaving) is allowed for any role except the last owner.
- An owner may delete the organization without first appointing another owner:
  the organization itself disappears atomically with all memberships.
- Ownership transfer requires an existing member and demotes the current owner
  to `admin`; it cannot leave the organization without an owner.

All organization ids supplied by clients are only candidates. The service
verifies membership before returning data or mutating state. Roles are loaded
from the store for every check; the client cannot choose a role.

## Service API

```rust
use std::sync::Arc;
use std::time::Duration;
use keldstone_orgs::{MemoryOrgStore, OrgService, Role};

let service = Arc::new(
    OrgService::new(MemoryOrgStore::new())
        .with_invitation_ttl(Duration::from_secs(60 * 60)),
);

// owner-1 creates an organization and becomes its owner.
let organization = service.create_organization("owner-1", "Acme").await?;

// Only owners/admins may invite, and the role must be below the inviter's.
let invitation = service
    .invite("owner-1", &organization.id, "member@example.com", Role::Member)
    .await?;

// Deliver `invitation.token` to the invited address. The response type redacts
// it in Debug output; never log it.
let accepted = service
    .accept_invitation("member-1", "member@example.com", &invitation.token)
    .await?;

// Active organization selection is explicit and checked against membership.
service.switch_active_organization("member-1", &organization.id).await?;
let active = service.active_organization("member-1").await?;
```

Other service methods:

- `list_organizations(user_id)`
- `organization(user_id, organization_id)`
- `membership(user_id, organization_id)`
- `list_members(actor_id, organization_id)`
- `provision_membership(organization_id, user_id, role)` — trusted
  server-side provisioning hook for SSO/SCIM-style integrations. It returns
  `(Membership, created)`, never grants `owner`, and returns an existing
  membership unchanged. It is not exposed by `OrgRouter`.
- `list_invitations(actor_id, organization_id)` (owner/admin)
- `revoke_invitation(actor_id, organization_id, invitation_id)`
- `change_role(actor_id, organization_id, member_id, role)` (owner only)
- `remove_member(actor_id, organization_id, member_id)`
- `rename_organization(actor_id, organization_id, new_name)` (owner/admin)
- `delete_organization(actor_id, organization_id)` (owner only)
- `transfer_ownership(organization_id, current_owner_id, new_owner_id)` —
  current owner only; both roles change atomically.
- `with_deletion_guard(guard)` — register an
  [`OrganizationDeletionGuard`](#organization-lifecycle) that can veto
  deletion before any row is removed.
- `with_clock(Arc<dyn Clock>)` and `with_invitation_ttl(Duration)` for
  deterministic time and expiry.

The default invitation lifetime is seven days; values below one second are
clamped. `keldstone-clock` supplies all expiry and timestamp decisions.

## Organization lifecycle

### Rename

`rename_organization(actor_id, organization_id, new_name)` requires an owner or
admin membership. Names are trimmed and must contain 1-128 printable
characters. The call returns the updated `Organization` with its `updated_at`
set from the service clock. Non-members receive the generic not-found error;
members receive `forbidden`. Audit metadata records the organization id and the
caller's role, never the old or new name.

### Delete

`delete_organization(actor_id, organization_id)` requires an owner membership.
The store removes, in one transaction, the organization row, every membership,
every invitation (pending, accepted, revoked, or expired), and every
active-organization selection that points at the organization. The store
re-checks the caller's owner role inside that transaction, so a concurrent
demotion cannot delete an organization using stale authority.

Deletion is intentionally **not idempotent**: deleting a missing or
already-deleted organization returns `404 Not Found`, and a caller who is not an
owner receives `403 Forbidden`. The last owner may delete the organization
without first promoting another owner because the organization no longer
exists; the last-owner rule still protects every existing organization from
being left ownerless. Deleting an organization does not revoke auth-session
accounts or sessions, which are owned by `keldstone-auth-session`.

### Transfer ownership

`transfer_ownership(organization_id, current_owner_id, new_owner_id)` changes
two memberships atomically:

1. `current_owner_id` must currently be an owner and is demoted to `admin`.
2. `new_owner_id` must be a different, existing member who is not already an
   owner and is promoted to `owner`.

Other owners, when an organization has several, keep their roles, so the
organization always retains at least one owner. A transfer that targets the
same user or an absent member is rejected; targeting an existing owner is a
conflict. Transfers are not idempotent: after success the former owner is an
admin, so repeating the request returns `403 Forbidden`. It targets an existing
member and does not send or create an invitation; invite and accept the member
first.

SQLx implementations use a transaction and conditional updates. A concurrent
demotion, removal, or competing transfer rolls the operation back and returns a
conflict instead of partially applying it. The memory store performs the same
checks and both role changes under one lock. Audit events record
`orgs.organization.transfer_ownership` with the organization id and both user
ids.

### Companion-crate state and deletion guards

Organization deletion cascades only through the four tables owned by this
crate. It cannot remove organization-scoped records owned by companion crates
that depend on `keldstone-orgs`:

- `keldstone-auth-sso` keeps connections in `keldstone_sso_connections` and pending
  logins in `keldstone_sso_pending`. Delete connections with
  `SsoService::delete_connection` (or the underlying store) before deleting an
  organization; pending rows expire naturally.
- `keldstone-scim` keeps tokens in `keldstone_scim_tokens` and user/group mappings
  in `keldstone_scim_users`, `keldstone_scim_groups`, and
  `keldstone_scim_group_members`. Revoke SCIM tokens with
  `ScimService::revoke_token` and remove non-owner mappings through the SCIM
  API (or a store-level cleanup) before deleting an organization. SCIM
  deliberately refuses to delete owner mappings, so an application that
  requires every mapping removed needs an application-owned cleanup path for
  that case.

Because this crate cannot depend on those crates, applications using them must
register an `OrganizationDeletionGuard` and clean up first, or implement an
equivalent application-owned cleanup contract:

```rust
use std::sync::Arc;
use keldstone_orgs::{
    OrgError, OrgService, OrgStoreFuture, OrganizationDeletionGuard,
};

// Application-owned adapter over SSO/SCIM stores.
trait ExternalOrgState: Send + Sync + 'static {
    fn has_organization_state<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, bool>;
}

struct NoExternalState {
    // Application-owned handle, such as an SSO or SCIM store.
    external: Arc<dyn ExternalOrgState>,
}

impl OrganizationDeletionGuard for NoExternalState {
    fn check_delete<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            if self.external.has_organization_state(organization_id).await? {
                return Err(OrgError::conflict(
                    "delete organization SSO/SCIM state first",
                ));
            }
            Ok(())
        })
    }
}

let service = OrgService::new(store)
    .with_deletion_guard(NoExternalState { external });
```

Guards run after owner authorization and before deletion, and a guard error
aborts the delete with all rows unchanged. They must only inspect state, not
mutate it. Without a guard, companion rows are left in place; they remain
scoped to the deleted organization id and are never transferred to another
organization, but their credentials and mappings should be revoked promptly.

## Router

`OrgRouter::new(Arc<OrgService<B>>)` mounts under `/orgs` by default. Change the
prefix with `.prefix("/v1/orgs")`. The router requires
`keldstone-auth-session`'s `AuthLayer` to have inserted `CurrentUser`; an
unauthenticated request receives `401`.

| Method | Path | Notes |
| --- | --- | --- |
| `GET` | `/orgs` | List the current user's organizations. |
| `POST` | `/orgs` | Body `{ "name": "Acme" }`; creator becomes owner. |
| `GET` | `/orgs/active` | Current active organization; `404` when none is selected. |
| `PUT` | `/orgs/active` | Body `{ "organizationId": "..." }`; membership checked. |
| `POST` | `/orgs/invitations/accept` | Body `{ "token": "..." }`; bound to the current user's email. |
| `GET` | `/orgs/{org_id}` | Membership required. |
| `PATCH` | `/orgs/{org_id}` | Body `{ "name": "..." }`; owner/admin. Returns the updated organization. |
| `DELETE` | `/orgs/{org_id}` | Owner only; `204`, and `404` for a missing or already-deleted organization. |
| `POST` | `/orgs/{org_id}/transfer-ownership` | Body `{ "newOwnerId": "..." }`; current owner only. Returns `OwnershipTransfer`. |
| `GET` | `/orgs/{org_id}/members` | Any member. |
| `POST` | `/orgs/{org_id}/invitations` | Body `{ "email": "...", "role": "member" }`; returns `NewInvitation` including the raw token once. |
| `GET` | `/orgs/{org_id}/invitations` | Owner/admin. |
| `DELETE` | `/orgs/{org_id}/invitations/{invitation_id}` | Owner/admin, following the invitation grant policy. |
| `PATCH` | `/orgs/{org_id}/members/{user_id}` | Body `{ "role": "admin" }`; owner only. |
| `DELETE` | `/orgs/{org_id}/members/{user_id}` | Removal/leave policy above. |

The invite route returns the raw token once to support applications without a
mailer. If an application sends invitation email itself, call the service
directly and avoid serializing the token in an API response that proxies may
log. Tokens are accepted in a request body, never in a URL path.

## Auth-session and guard integration

```rust
use std::sync::Arc;
use keldstone::App;
use keldstone::cookies::CookieManager;
use keldstone::sessions::{Key, MemorySessionStore, Sessions};
use keldstone_auth_session::{AuthConfig, AuthRouter, AuthService, MemoryAuthStore};
use keldstone_orgs::{MemoryOrgStore, OrgRouter, OrgRoleGuard, OrgService, OrganizationContextLayer};

let auth = Arc::new(
    AuthService::new(MemoryAuthStore::new())
        .with_config(AuthConfig::default()),
);
let auth_router = AuthRouter::new(Arc::clone(&auth));
let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[7_u8; 64]))
    .secure(false);

let orgs = Arc::new(OrgService::new(MemoryOrgStore::new()));
let org_router = OrgRouter::new(Arc::clone(&orgs));

let mut app = App::new(())
    .layer(CookieManager::new())
    .layer(sessions)
    .layer(auth_router.layer());
auth_router.mount(&mut app)?;
org_router.mount(&mut app)?;

// Any authenticated app route can require a verified organization role.
app.group("/admin", |group| {
    group.layer(OrganizationContextLayer::header(
        Arc::clone(&orgs),
        "x-organization-id",
    ));
    group
        .get("/reports")
        .input::<()>()
        .guard(OrgRoleGuard::owner())
        .handle(reports)?;
    Ok(())
})?;
```

`OrganizationContextLayer` inserts an `OrganizationContext { user_id,
organization_id, role }` after checking membership. Sources:

- `OrganizationContextLayer::header(service, "x-organization-id")` treats the
  header as a candidate id and never trusts it without a membership lookup.
- `OrganizationContextLayer::active(service)` uses the user's server-side
  active selection; no selection is a `400`.

`OrgRoleGuard::member()`, `::admin()`, and `::owner()` require minimum roles.
They also check that the context's user matches `CurrentUser`, so a stale or
mismatched context cannot authorize a request. Missing authentication is `401`;
missing membership or an insufficient role is `403`.

## Invitation security

- Raw tokens are generated from two UUIDv4 values (64 hex characters) and
  returned exactly once.
- Stores persist only a hex SHA-256 digest. No plaintext token is written to
  memory/SQL stores or included in `Debug` output.
- Acceptance is single-use, expiry-checked, revoked-checked, and email-bound.
  The store performs consumption and membership creation atomically.
- The membership role and organization come from the invitation record, not
  from acceptance input. Invitations granting `owner` are rejected by both
  service and store.
- Accepting an invitation for an existing membership returns a conflict and
  revokes the pending invitation.
- Acceptance checks that the normalized email of the authenticated `CurrentUser`
  matches the invitation. Applications should enable verified-email login or
  otherwise ensure the account email is verified before using invitations.
- Expired/revoked/already-used tokens return the same generic invalid-invitation
  error.
- Creating, listing, and revoking invitations follows the role policy above.
- This crate does not send email and does not implement invitation resend;
  create a new invitation instead.

## Active organization semantics

Active organization is a server-side per-user selection stored by the store. It
is not inferred from a header, path, or session by default.

- Creating or accepting an organization does not change the active selection.
- `switch_active_organization` verifies membership before storing the selection.
- `active_organization` verifies membership again and clears a stale selection
  when membership no longer exists.
- Removing a member clears that member's active selection for the organization.
- The router's `/orgs/active` route and `OrganizationContextLayer::active`
  operate on this selection.

## Audit events

Enable `audit` and call `.with_audit(sink)` on the service. Actions are:

- `orgs.organization.create`
- `orgs.organization.rename`
- `orgs.organization.delete`
- `orgs.organization.transfer_ownership`
- `orgs.invitation.create`
- `orgs.invitation.accept`
- `orgs.invitation.list` (denied attempts)
- `orgs.invitation.revoke`
- `orgs.membership.role_change`
- `orgs.membership.remove`
- `orgs.membership.provision`
- `orgs.active_organization.switch`

Events use `AuditActor::User`, the target id, and safe metadata such as the
organization id, member ids, and role names. Lifecycle events never include
organization names, old/new names, invitation tokens, email addresses,
passwords, session ids, or request bodies. A denied delete due to a deletion
guard records the reason as `deletion_guard` without echoing guard error detail.
Store failures are not encoded into audit detail.

## SQLx storage and SQL setup

Enable a driver feature, create the fixed tables, and use `SqlxOrgStore`:

```rust
use sqlx::sqlite::SqlitePoolOptions;
use keldstone_orgs::{SqlxOrgStore, setup_sqlite};

let pool = SqlitePoolOptions::new()
    .max_connections(1)
    .connect("sqlite::memory:")
    .await?;
setup_sqlite(&pool).await?;
let store = SqlxOrgStore::new(pool);
```

`setup`/`setup_sqlite`/`setup_postgres`/`setup_mysql` create these fixed tables:

```sql
CREATE TABLE IF NOT EXISTS keldstone_organizations (
  id VARCHAR(64) PRIMARY KEY NOT NULL,
  name VARCHAR(128) NOT NULL,
  created_at BIGINT NOT NULL,
  updated_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS keldstone_org_memberships (
  organization_id VARCHAR(64) NOT NULL,
  user_id VARCHAR(64) NOT NULL,
  role VARCHAR(16) NOT NULL,
  created_at BIGINT NOT NULL,
  updated_at BIGINT NOT NULL,
  PRIMARY KEY (organization_id, user_id)
);

CREATE TABLE IF NOT EXISTS keldstone_org_invitations (
  id VARCHAR(64) PRIMARY KEY NOT NULL,
  organization_id VARCHAR(64) NOT NULL,
  email VARCHAR(320) NOT NULL,
  role VARCHAR(16) NOT NULL,
  token_hash VARCHAR(64) NOT NULL UNIQUE,
  invited_by VARCHAR(64) NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  accepted_at BIGINT,
  accepted_by VARCHAR(64),
  revoked_at BIGINT
);

CREATE TABLE IF NOT EXISTS keldstone_org_active (
  user_id VARCHAR(64) PRIMARY KEY NOT NULL,
  organization_id VARCHAR(64) NOT NULL,
  selected_at BIGINT NOT NULL
);
```

`SqlxOrgStore` is generic over SQLx databases and supports SQLite, PostgreSQL,
and MySQL through the matching features. PostgreSQL placeholder rewriting and
unique-violation mapping are built in. The schema is fixed; applications that
need custom schema ownership can implement `OrgStore` directly. Only invitation
digests are stored; there is no plaintext token column. Rename, deletion, and
ownership transfer use the same four tables and need no schema migration;
custom stores must override those `OrgStore` methods.

## Tenancy integration

With `tenancy` enabled, the crate exposes an explicit bridge:

```rust
use keldstone_orgs::{OrganizationContextLayer, OrganizationTenantResolver};

app.group("/tenant", |group| {
    group.layer(OrganizationContextLayer::active(orgs.clone()));
    group.layer(keldstone_tenancy::TenantLayer::new(
        OrganizationTenantResolver,
    ));
    // The handler can now read the verified tenant extension.
    group.get("/reports").input::<()>().guard(OrgRoleGuard::admin()).handle(reports)?;
    Ok(())
})?;
```

The resolver maps the verified `OrganizationContext::organization_id` to a
validated `keldstone_tenancy::TenantId`. `OrganizationContext::tenant_id()` and
`tenancy_tenant()` expose the same mapping for application code.

**This crate never applies RLS claims automatically.** Mounting the tenancy
layer above is an explicit application policy. For PostgreSQL row-level
security, configure policies and use an explicit transaction-scoped helper such
as `keldstone_sqlx::begin_tenant_transaction(&pool, tenant.id())` in the query
layer. The organization middleware does not call `set_config`, choose a tenant
transaction, or change SQLx session state.

## Tests

The crate's tests are offline:

```sh
cargo test -p keldstone-orgs --features "audit,sqlite,tenancy"
cargo clippy -p keldstone-orgs --all-targets \
  --features "audit,sqlite,tenancy" --no-deps -- -D warnings
cargo doc -p keldstone-orgs --no-deps --features "audit,sqlite,tenancy"
```

`tests/drivers.rs` contains PostgreSQL and MySQL lifecycle smoke tests. They
return immediately unless `KELDSTONE_TEST_POSTGRES_URL` or
`KELDSTONE_TEST_MYSQL_URL` is set, matching the workspace driver-test
convention.

Coverage includes the full memory lifecycle, invitation misuse/expiry/single-use,
role escalation and last-owner constraints, organization rename/delete/transfer
authorization and cleanup, deletion-guard vetoes, hashed token storage, SQLite
store round-trip and rollback, conditional/racing transfer safety, audit event
safety, and router/guard/active-organization integration with the real
auth-session middleware.

## Limitations

- No billing, subscriptions, or entitlements. SSO/SAML/OIDC federation and
  SCIM provisioning are provided by separate companion crates; this crate only
  exposes the trusted `provision_membership` and `OrgStore::create_membership`
  hooks they can build on.
- No automatic RLS claims, tenant transaction selection, or database policy
  application. Tenancy integration is an explicit opt-in resolver only.
- No email delivery, invitation resend, or background expiry job. Expired rows
  are rejected and remain available for listing/cleanup.
- No nested organizations, teams, custom roles, or per-resource permissions.
- Organization deletion only cascades through this crate's four tables. State in
  `keldstone-auth-sso` and `keldstone-scim` must be cleaned up by the application;
  register an `OrganizationDeletionGuard` to make deletion fail closed while
  that external state exists.
- Custom `OrgStore` implementations must override the new rename, delete, and
  ownership-transfer methods to enable those service calls. The trait defaults
  return an unsupported-store error so existing implementors keep compiling;
  the memory and SQLx stores implement all three.
- No invitation rate limiting; compose framework rate-limiting/CSRF middleware
  as needed.
- The last-owner checks for role changes and membership removal are
  service-level checks from a membership snapshot. Invitation acceptance is
  atomic in the store, and ownership transfer is transactional with conditional
  updates, but concurrent owner demotion/removal across multiple processes can
  still race; serialize those rare administrative changes at the application or
  database level if that matters.
- The fixed schema has no foreign keys and only primary-key/unique-token
  indexes. Lifecycle cleanup explicitly deletes related rows in one
  transaction, but an invitation or membership write that passes its
  authorization check concurrently with a delete can race on some databases.
  Applications needing stricter referential integrity, extra indexes, or
  serialized writes can use a custom `OrgStore` and schema.
- `MemoryOrgStore` is single-process and intended for tests or simple
  deployments. Use the SQLx store for multi-process persistence.
