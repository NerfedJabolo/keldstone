//! Organization, membership, role, invitation, active-organization, and
//! organization-lifecycle domain for Keldstone applications.
//!
//! This companion crate is deliberately separate from `keldstone` and
//! `keldstone-auth-session`. Accounts come from `keldstone-auth-session`'s
//! `CurrentUser`; the organization domain owns organizations, memberships,
//! roles (`owner`, `admin`, `member`), email-bound single-use invitations, and
//! per-user active-organization selection, plus rename, deletion, and
//! ownership-transfer lifecycle operations.
//!
//! # Layers
//!
//! - [`OrgService`] enforces permissions, role escalation rules, invitation
//!   expiry, the last-owner constraints, organization rename/delete, and
//!   ownership transfer. It uses `keldstone-clock` for deterministic expiry and
//!   can record safe `keldstone-audit` events.
//! - [`OrgStore`] is the persistence boundary. [`MemoryOrgStore`] is included
//!   for tests and single-process applications. The optional `sqlx` feature
//!   adds `SqlxOrgStore` and fixed-schema setup helpers; enable `sqlite`,
//!   `postgres`, or `mysql` for the corresponding driver.
//! - [`OrgRouter`] mounts JSON routes under `/orgs` and derives the acting user
//!   from [`keldstone_auth_session::CurrentUser`].
//! - [`OrganizationContextLayer`] resolves and verifies a membership into an
//!   [`OrganizationContext`] extension. [`OrgRoleGuard`] enforces minimum owner,
//!   admin, or member roles on routes. With the optional `tenancy` feature,
//!   `OrganizationTenantResolver` maps a verified organization context to a
//!   `keldstone-tenancy` tenant, but only when an application explicitly mounts
//!   the tenant layer and configures its own policy.
//!
//! # Security summary
//!
//! Invitation tokens are high-entropy random values returned once. Stores
//! persist only their SHA-256 digest. Acceptance is email-bound, expiry-checked,
//! and single-use. Invitations can never grant the owner role; only an owner
//! can change roles, and the last owner cannot be demoted, removed, or leave
//! until another owner exists. The router and context layer always verify
//! membership before trusting a client-supplied organization id, and active
//! organizations are server-side selections.
//!
//! Organization deletion removes this crate's organization, membership,
//! invitation, and active-selection rows in one store transaction. It does not
//! remove organization-scoped state owned by optional companion crates such as
//! `keldstone-auth-sso` and `keldstone-scim`; applications using those crates can
//! register an [`OrganizationDeletionGuard`] to reject deletion until that
//! state is cleaned up.
//!
//! See the crate README for SQL setup, route tables, integration examples, and
//! limitations (no billing; SSO and SCIM live in companion crates; no automatic
//! RLS claims). The trusted `provision_membership` hook lets those integrations
//! create memberships without changing existing router APIs.

mod context;
mod error;
mod model;
mod router;
mod service;
mod store;

#[cfg(feature = "sqlx")]
mod sqlx_store;

#[cfg(feature = "tenancy")]
pub use context::OrganizationTenantResolver;
pub use context::{
    OrgRoleGuard, OrganizationContext, OrganizationContextLayer, OrganizationSource,
};
pub use error::{OrgError, OrgResult};
pub use model::{
    ActiveOrganization, Invitation, InvitationRecord, Membership, NewInvitation, Organization,
    OwnershipTransfer, Role,
};
pub use router::OrgRouter;
pub use service::{DEFAULT_INVITATION_TTL, OrgService};
#[cfg(feature = "mysql")]
pub use sqlx_store::setup_mysql;
#[cfg(feature = "postgres")]
pub use sqlx_store::setup_postgres;
#[cfg(feature = "sqlite")]
pub use sqlx_store::setup_sqlite;
#[cfg(feature = "sqlx")]
pub use sqlx_store::{ORG_SCHEMA_SQL, SqlxOrgStore, setup};
pub use store::{MemoryOrgStore, OrgStore, OrgStoreFuture, OrganizationDeletionGuard};

#[cfg(test)]
mod tests;
