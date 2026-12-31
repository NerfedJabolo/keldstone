//! Enterprise per-organization SAML Web SSO for Keldstone.
//!
//! `keldstone-auth-saml` adds SP-initiated SAML 2.0 Web Browser SSO connections
//! to an application that already uses `keldstone-auth-session` for accounts
//! and `keldstone-orgs` for organizations. Each connection belongs to one
//! organization and configures its own IdP metadata, SP entity id, ACS URL,
//! email attribute, allowed email domains, auto-join policy, and default role.
//! Login uses the HTTP-Redirect binding for `AuthnRequest` and the HTTP-POST
//! binding for `SAMLResponse`.
//!
//! # Protocol boundary
//!
//! All SAML parsing, XMLDSig verification, canonicalization, metadata parsing,
//! and response validation are delegated to the pinned `samael` 0.1.0 crate
//! (`sp` feature only; SHA-1 and RSA PKCS#1 v1.5 are not enabled). This crate
//! does not implement XMLDSig, canonicalization, or SAML parsing itself.
//!
//! # Layers
//!
//! - [`SamlService`] owns admin authorization, IdP metadata validation,
//!   connection lifecycle, SP metadata generation, login start/ACS
//!   orchestration, signature and replay checks, verified email and domain
//!   policy, account resolution through
//!   [`keldstone_auth_session::AuthService::external_login`], and optional
//!   organization membership provisioning through
//!   [`keldstone_orgs::OrgService::provision_membership`].
//! - [`SamlConnectionStore`], [`SamlPendingStore`], and [`SamlReplayStore`]
//!   form the persistence boundary. [`MemorySamlStore`] is bounded and intended
//!   for tests or single-process deployments. The `sqlx` feature provides
//!   `SqlxSamlStore` and fixed-schema setup helpers for SQLite, PostgreSQL,
//!   and MySQL.
//! - [`SamlRouter`] mounts connection-scoped start, ACS, and SP metadata routes.
//!   [`SamlAdminRouter`] mounts connection management routes requiring
//!   `CurrentUser` and owner/admin organization membership.
//! - [`SamlOrganizationDeletionGuard`] can be registered with
//!   [`keldstone_orgs::OrgService::with_deletion_guard`] to prevent deleting an
//!   organization while SAML connections remain.
//!
//! # Security summary
//!
//! - SP-initiated Web SSO only. `InResponseTo` is checked with
//!   `ExpectedRequest::One` for the samael-generated request id stored in the
//!   one-time pending record, so unsolicited and IdP-initiated responses are
//!   rejected. RelayState is only the opaque pending token.
//! - Login state is 256 random bits. Only its SHA-256 digest is stored, and
//!   pending records are consumed atomically once, bound to a connection and
//!   organization, and expired using the injected `keldstone-clock` clock. The
//!   pending TTL defaults to ten minutes and is clamped to one second through
//!   one hour.
//! - IdP metadata is bounded at 4 MiB, parsed with samael's
//!   `EntityDescriptor::from_xml`, stored verbatim, and validated for a signing
//!   certificate and an unexpired HTTP-Redirect SSO endpoint using the injected
//!   clock. Metadata is never fetched from a URL and its embedded signature is
//!   not verified; administrators establish metadata trust out of band.
//! - Each SAML verification uses samael with `want_assertions_signed(true)`,
//!   `enforce_certificate_validity(true)`, the injected clock through
//!   `*_at` APIs, and samael's default `SignaturePolicy` (no SHA-1, minimum RSA
//!   2048 bits). At least one verified signature must cover the assertion;
//!   samael's normal verification accepts a signed outer Response or a signed
//!   Assertion. An optional
//!   [`SamlService::with_require_assertions_signed`] policy can require a
//!   signature on the Assertion itself. The SP does not sign AuthnRequests and
//!   does not configure assertion decryption.
//! - Accepted assertion ids are persisted atomically until the assertion's
//!   replay deadline and rejected if reused. Expired entries are purged and can
//!   be cleaned by [`SamlService::cleanup_replay`].
//! - The verified assertion must contain a nonempty `NameID` and the configured
//!   email attribute. The email is treated as verified only because a verified
//!   signature covers the assertion. Its domain must match the allowlist when
//!   one is configured.
//! - Account resolution uses provider key `saml:{connection_id}` and preserves
//!   the auth-session registration and linking policy. Auto-join requires
//!   `auto_join` and at least one allowed domain. The configured default role
//!   can never be owner, and existing membership roles are never changed.
//! - Admin operations require an owner or admin membership in the organization.
//!   Organization and connection ids from routes are candidates only. Public
//!   models never contain stored IdP metadata XML.
//! - Audit events, when enabled, use `saml.connection.*`, `saml.login.*`, and
//!   `saml.membership.provision` actions with server-side ids and safe metadata.
//!   They never contain assertion XML, SAMLResponse, RelayState, request or
//!   assertion ids, email addresses, or other assertion payloads.
//!
//! # Out of scope
//!
//! This crate intentionally has no IdP-initiated SSO, single logout, artifact
//! binding, ECP, remote metadata URL fetching, encrypted assertion decryption,
//! SP-signed AuthnRequests, attribute/group/role mapping beyond the configured
//! email attribute, allowed email domains, auto-join, and default role, and no
//! UI. Encrypted assertions are rejected because no decryption keys are
//! configured.
//!
//! # Deployment requirements
//!
//! Multi-instance deployments must use a shared connection, pending, and
//! replay store (for example `SqlxSamlStore`). Start and ACS requests do not
//! need to reach the same instance when the stores are shared. Clocks must be
//! synchronized. The bounded [`MemorySamlStore`] is single-process only.
//!
//! The ACS route is form-urlencoded. The application must enable
//! `keldstone/form` (this crate enables it for its own dependency) and ensure
//! its HTTP request-body limit accommodates the configured SAML response size.
//! The default Keldstone body limit is 1 MiB; samael accepts at most 4 MiB of
//! decoded XML, whose base64 form is [`MAX_RESPONSE_BASE64_BYTES`] bytes before
//! form-encoding expansion. Typical signed responses are far smaller.
//!
//! # Cargo features
//!
//! | Feature | Effect |
//! | --- | --- |
//! | default | Bounded memory store, service, routers, and protocol support. |
//! | `audit` | Safe `keldstone-audit` events and enables `keldstone-orgs/audit`. |
//! | `sqlx` | Generic `SqlxSamlStore` and fixed-schema setup helpers. |
//! | `sqlite` | Enables `sqlx/sqlite`, `SqlxSamlStore`, and `setup_sqlite`. |
//! | `postgres` | Enables `sqlx/postgres` and `setup_postgres`. |
//! | `mysql` | Enables `sqlx/mysql`, `setup_mysql`, and MySQL RSA support. |
//!
//! No SQL driver, audit sink, or network access is enabled by default.
//!
//! # Related account semantics
//!
//! External identities are keyed as `saml:{connection_id}`. A linked subject
//! signs in regardless of later email changes, but every login still verifies
//! the assertion's email and domain policy after signature verification before
//! resolving the account.
//! New accounts and linking of an existing unlinked email follow
//! [`keldstone_auth_session::AuthConfig`] (`allow_external_registration` and
//! `auto_link_verified_email`); this crate does not silently link an existing
//! account by email. Recreating a connection with a new id creates a new
//! identity namespace.
//!
//! # Storage and SQL setup
//!
//! Enable `sqlx` and one or more driver features, create the fixed tables with
//! `setup` (or `setup_sqlite`, `setup_postgres`, `setup_mysql`), and use
//! `SqlxSamlStore`. The tables are `keldstone_saml_connections`,
//! `keldstone_saml_pending`, and `keldstone_saml_replay`. Pending rows store
//! only the SHA-256 digest of RelayState. The README includes the exact DDL and
//! setup snippet.

#![forbid(unsafe_code)]

mod error;
mod guard;
mod headers;
mod limits;
mod model;
mod protocol;
mod random;
mod routes;
mod service;
#[cfg(feature = "sqlx")]
mod sqlx_store;
mod store;
mod util;
mod validation;

pub use error::{SamlError, SamlResult};
pub use guard::SamlOrganizationDeletionGuard;
pub use keldstone_orgs::Role;
pub use limits::{
    MAX_ASSERTION_ID_LEN, MAX_METADATA_BYTES, MAX_RELAY_STATE_LEN, MAX_REQUEST_ID_LEN,
    MAX_RESPONSE_BASE64_BYTES, MAX_RESPONSE_XML_BYTES,
};
pub use model::{
    NewSamlConnection, PendingSamlLogin, SamlConnection, SamlConnectionRecord, SamlLogin,
    SamlLoginResponse, SamlStart, UpdateSamlConnection,
};
pub use routes::{SamlAdminRouter, SamlRouter};
pub use service::{DEFAULT_PENDING_TTL, MAX_PENDING_TTL, MIN_PENDING_TTL, SamlService};
#[cfg(feature = "mysql")]
pub use sqlx_store::setup_mysql;
#[cfg(feature = "postgres")]
pub use sqlx_store::setup_postgres;
#[cfg(feature = "sqlite")]
pub use sqlx_store::setup_sqlite;
#[cfg(feature = "sqlx")]
pub use sqlx_store::{
    SAML_SCHEMA_MYSQL_SQL, SAML_SCHEMA_SQL, SqlxRowsAffected, SqlxSamlStore, setup,
};
pub use store::{
    DEFAULT_CONNECTION_CAPACITY, DEFAULT_PENDING_CAPACITY, DEFAULT_REPLAY_CAPACITY,
    MemorySamlStore, SamlConnectionStore, SamlPendingStore, SamlReplayStore, SamlStore,
    SamlStoreFuture,
};

#[cfg(test)]
mod tests;
