//! Enterprise per-organization OIDC single sign-on for Keldstone.
//!
//! `keldstone-auth-sso` adds OIDC SSO connections to an application that already
//! uses `keldstone-auth-session` for accounts and `keldstone-orgs` for
//! organizations. Each connection belongs to one organization and configures
//! its own issuer, client, redirect URI, scopes, allowed email domains,
//! auto-join policy, and default role. This first production slice implements
//! OIDC authorization-code login only; SAML is intentionally deferred.
//!
//! # Layers
//!
//! - [`SsoService`] owns admin authorization, connection validation, client
//!   secret encryption, login start/callback orchestration, verified email and
//!   domain checks, account resolution through
//!   [`keldstone_auth_session::AuthService::external_login`], and optional
//!   organization membership provisioning through
//!   [`keldstone_orgs::OrgService::provision_membership`].
//! - [`SsoConnectionStore`] and [`SsoPendingStore`] form the persistence
//!   boundary. [`MemorySsoStore`] is bounded and intended for tests or
//!   single-process deployments. The `sqlx` feature provides
//!   `SqlxSsoStore` and fixed-schema setup helpers for SQLite, PostgreSQL,
//!   and MySQL.
//! - [`OidcProvider`] is the protocol boundary. [`OpenIdConnectProvider`] uses
//!   OIDC discovery, PKCE S256, nonce verification, and ID-token signature,
//!   issuer, audience, and expiry validation through the `openidconnect`
//!   crate. [`ConfiguredOpenIdConnectProvider`] adds explicit outbound escapes
//!   for a local development IdP. Applications and offline tests can inject
//!   another provider.
//! - [`SsoRouter`] mounts per-connection start/callback routes and signs the
//!   resolved user into the application session. [`SsoAdminRouter`] mounts
//!   connection management routes that require the auth-session layer and
//!   re-check owner/admin organization roles.
//!
//! # Security summary
//!
//! - Login uses authorization code + PKCE + unpredictable state + nonce.
//!   Only the SHA-256 digest of state is stored, and pending records are
//!   consumed atomically once. Pending records expire using the injected
//!   `keldstone-clock` clock and are bounded by TTL.
//! - Pending records contain the PKCE verifier and nonce encrypted with the
//!   caller-provided [`ClientSecretCipher`] key; the same cipher encrypts OIDC
//!   client secrets before they reach any store. Client secrets and state
//!   values are redacted from `Debug` output and are never returned by admin
//!   routes.
//! - The callback resolves the connection from the server-side pending record.
//!   It never trusts a client-supplied organization id, and a connection id in
//!   the route must match the pending record. The provider must return a
//!   verified ID-token email; missing or unverified emails are rejected. When
//!   the connection has allowed email domains, the verified email domain must
//!   match.
//! - Auto-join requires `auto_join`, at least one allowed domain, and a
//!   verified email domain match. The configured default role can never be the
//!   owner role, and an existing membership's role is never changed.
//! - Admin operations require an owner or admin membership in the organization.
//!   Organization and connection ids from routes are candidates only; the
//!   service verifies ownership before mutation.
//! - The default OIDC provider requires HTTPS and public destinations for the
//!   issuer, discovered endpoints, and remote JWKS, with connection-time DNS
//!   validation, no redirects, and no environment proxies. Applications can
//!   inject an explicitly configured provider for a local development IdP.
//! - Audit events, when enabled, use `sso.connection.*`, `sso.login.*`, and
//!   `sso.membership.provision` actions with server-side ids and safe metadata.
//!   They never contain secrets, tokens, state values, codes, nonces, PKCE
//!   verifiers, or email addresses.
//!
//! # Deployment requirements
//!
//! Multi-instance deployments must use a shared pending-state and connection
//! store (for example `SqlxSsoStore`) and configure the same
//! [`ClientSecretCipher`] key on every instance. Start and callback requests do
//! not need to land on the same instance when both stores are shared. Clocks
//! used for pending-state expiry should be synchronized, typically through NTP.
//! The bounded [`MemorySsoStore`] is single-process only.
//!
//! # Cargo features
//!
//! | Feature | Effect |
//! | --- | --- |
//! | default | Memory store, service, routers, and discovery-based provider. |
//! | `audit` | Safe `keldstone-audit` events and enables `keldstone-orgs/audit`. |
//! | `sqlx` | Generic `SqlxSsoStore` and fixed-schema setup helpers. |
//! | `sqlite` | Enables `sqlx/sqlite`, `SqlxSsoStore`, and `setup_sqlite`. |
//! | `postgres` | Enables `sqlx/postgres` and `setup_postgres`. |
//! | `mysql` | Enables `sqlx/mysql`, `setup_mysql`, and MySQL RSA support. |
//!
//! No SQL driver, audit sink, or live network access is enabled by default.
//!
//! # Related account semantics
//!
//! External identities are keyed as `sso:{connection_id}`. A linked subject
//! signs in regardless of later email changes, but every login still verifies
//! the provider's verified email and domain policy before resolving the
//! account. New accounts and linking of an existing unlinked email follow
//! [`keldstone_auth_session::AuthConfig`] (`allow_external_registration` and
//! `auto_link_verified_email`); this crate does not silently link an existing
//! account by email. Recreating a connection with a new id creates a new
//! identity namespace, so applications should preserve connection ids when they
//! need stable links.
//!
//! # Storage and SQL setup
//!
//! Enable `sqlx` and one or more driver features, create the fixed tables with
//! `setup` (or `setup_sqlite`, `setup_postgres`, `setup_mysql`), and use
//! `SqlxSsoStore`. The tables are `keldstone_sso_connections` and
//! `keldstone_sso_pending`; both contain unique keys and only ciphertext for
//! client-secret and pending-login values. The README includes the exact DDL
//! and setup snippet.
//! [`keldstone_orgs::OrgService::provision_membership`] is the additive
//! organization hook used for auto-join; custom `keldstone_orgs::OrgStore`
//! implementations must override `create_membership` to support it.
//!
//! # SAML deferral and limitations
//!
//! SAML is intentionally deferred for Keldstone 1.1; this crate contains no SAML
//! assertion, metadata, XML-signature, or SAML route support. This slice also
//! has no discovery cache, IdP group/role sync beyond the default role, OIDC
//! logout or token storage, key-version rotation for the cipher, background
//! pending-state purge job, UI, or per-connection admin-configurable SSRF egress
//! filtering (the application can configure the provider's outbound policy).
//! Discovery helpers are service-level routing hints; applications must
//! rate-limit login starts and directory lookups. The README documents the
//! complete API, security model, multi-instance requirements, and limitations.
//!
//! The crate README documents the full API, SQL schema, security model,
//! multi-instance behavior, SAML deferral, and current limitations.

mod cipher;
mod error;
mod model;
mod provider;
mod random;
mod routes;
mod service;
#[cfg(feature = "sqlx")]
mod sqlx_store;
use keldstone_http_client::egress as ssrf;
mod store;
mod util;

pub use cipher::ClientSecretCipher;
pub use error::{SsoError, SsoResult};
pub use keldstone_orgs::Role;
pub use model::{
    ClientSecret, EncryptedSsoSecret, NewSsoConnection, PendingSsoLogin, SsoConnection,
    SsoConnectionRecord, SsoLogin, SsoLoginResponse, SsoStart, UpdateSsoConnection,
};
pub use provider::{
    ConfiguredOpenIdConnectProvider, OidcAuthorization, OidcFuture, OidcIdentity, OidcProvider,
    OpenIdConnectProvider,
};
pub use routes::{SsoAdminRouter, SsoRouter};
pub use service::{DEFAULT_PENDING_TTL, MAX_PENDING_TTL, MIN_PENDING_TTL, SsoService};
#[cfg(feature = "mysql")]
pub use sqlx_store::setup_mysql;
#[cfg(feature = "postgres")]
pub use sqlx_store::setup_postgres;
#[cfg(feature = "sqlite")]
pub use sqlx_store::setup_sqlite;
#[cfg(feature = "sqlx")]
pub use sqlx_store::{SSO_SCHEMA_SQL, SqlxRowsAffected, SqlxSsoStore, setup};
pub use store::{
    DEFAULT_CONNECTION_CAPACITY, DEFAULT_PENDING_CAPACITY, MemorySsoStore, SsoConnectionStore,
    SsoPendingStore, SsoStore, SsoStoreFuture,
};

#[cfg(test)]
mod tests;
