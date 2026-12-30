//! SCIM 2.0 user and group provisioning for Keldstone organizations.
//!
//! This companion crate implements the inbound, enterprise-facing SCIM 2.0
//! slice for Keldstone:
//!
//! - Per-organization SCIM bearer tokens. Only SHA-256 secret digests are
//!   stored; the raw token is returned once and verification is constant-time.
//! - SCIM 2.0 discovery, Users, and Groups endpoints with
//!   `application/scim+json` responses, basic `eq` filters, pagination, PATCH,
//!   and RFC 7644 error resources.
//! - User provisioning into the existing `keldstone-auth-session` account store
//!   as passwordless accounts. SCIM never sets a password.
//! - Group storage and explicit, opt-in group-to-role mapping. SCIM can grant
//!   `admin` or `member`, never `owner`; owner memberships are never modified.
//! - Bounded in-memory storage plus optional fixed-schema SQLx storage for
//!   SQLite, PostgreSQL, and MySQL.
//! - Safe audit events and deterministic timestamps through `keldstone-clock`.
//!
//! Applications construct a [`ScimService`] from their auth service,
//! organization service, and SCIM store, mount [`ScimRouter`] for SCIM
//! clients, and mount [`ScimAdminRouter`] behind `keldstone-auth-session`'s
//! `AuthLayer` for token management.
//!
//! See the crate README for the base URL, token flow, SQL tables, and
//! limitations.

mod error;
mod model;
mod router;
mod service;
mod store;

#[cfg(feature = "sqlx")]
mod sqlx_store;

pub use error::{SCIM_CONTENT_TYPE, ScimError, ScimResult};
pub use model::{
    DEFAULT_MAX_RESULTS, MAX_MAX_RESULTS, NewScimToken, SCIM_ERROR_SCHEMA, SCIM_GROUP_SCHEMA,
    SCIM_LIST_RESPONSE_SCHEMA, SCIM_PATCH_OP_SCHEMA, SCIM_RESOURCE_TYPES_SCHEMA,
    SCIM_SCHEMAS_SCHEMA, SCIM_SERVICE_PROVIDER_CONFIG_SCHEMA, SCIM_USER_SCHEMA, ScimConfig,
    ScimGroup, ScimGroupInput, ScimGroupPatch, ScimList, ScimName, ScimPrincipal,
    ScimProvisioningRole, ScimRoleMapping, ScimToken, ScimTokenRecord, ScimUser, ScimUserInput,
    ScimUserPatch,
};
pub use router::{ScimAdminRouter, ScimRouter};
pub use service::{SCIM_TOKEN_PREFIX, ScimService};
#[cfg(feature = "mysql")]
pub use sqlx_store::setup_mysql;
#[cfg(feature = "postgres")]
pub use sqlx_store::setup_postgres;
#[cfg(feature = "sqlite")]
pub use sqlx_store::setup_sqlite;
#[cfg(feature = "sqlx")]
pub use sqlx_store::{SCIM_SCHEMA_SQL, SqlxScimStore, setup};
pub use store::{
    DEFAULT_MEMORY_CAPACITY, MAX_MEMORY_CAPACITY, MemoryScimStore, ScimStore, ScimStoreFuture,
};

#[cfg(test)]
mod tests;
