//! Per-organization OIDC connection management and login orchestration.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use keldstone::http::StatusCode;
#[cfg(feature = "audit")]
use keldstone_audit::{AuditActor, AuditEvent, AuditLog, AuditOutcome, AuditSink};
use keldstone_auth_session::{AuthError, AuthService, AuthStore};
use keldstone_clock::{Clock, SystemClock};
use keldstone_orgs::{Membership, OrgError, OrgService, OrgStore, Role};
use openidconnect::url::Url;
use uuid::Uuid;

use crate::cipher::ClientSecretCipher;
use crate::error::{SsoError, SsoResult};
use crate::model::{
    ClientSecret, NewSsoConnection, PendingSsoLogin, SsoConnection, SsoConnectionRecord, SsoLogin,
    SsoStart, UpdateSsoConnection,
};
use crate::provider::{OidcProvider, OpenIdConnectProvider};
use crate::random::random_array;
use crate::ssrf::is_public_ip;
use crate::store::SsoStore;
use crate::util::pending_state_hash;

/// Default pending-login lifetime: ten minutes.
pub const DEFAULT_PENDING_TTL: Duration = Duration::from_secs(10 * 60);
/// Minimum pending-login lifetime accepted by [`SsoService::with_pending_ttl`].
pub const MIN_PENDING_TTL: Duration = Duration::from_secs(1);
/// Maximum pending-login lifetime accepted by [`SsoService::with_pending_ttl`].
pub const MAX_PENDING_TTL: Duration = Duration::from_secs(60 * 60);

const DEFAULT_SCOPES: [&str; 2] = ["email", "profile"];
const MAX_DISPLAY_NAME_LEN: usize = 128;
const MAX_URL_LEN: usize = 512;
const MAX_CLIENT_ID_LEN: usize = 255;
const MAX_CLIENT_SECRET_LEN: usize = 4096;
const MAX_SCOPE_LEN: usize = 128;
const MAX_DOMAIN_LEN: usize = 253;
const MAX_SUBJECT_LEN: usize = 512;
const MAX_EMAIL_LEN: usize = 320;
const PENDING_STATE_BYTES: usize = 32;

/// OIDC SSO connection management and authorization-code login service.
///
/// The service checks organization admin/owner roles through the supplied
/// [`OrgService`], encrypts client secrets before persistence, and delegates
/// account resolution to [`AuthService::external_login`]. Provider discovery,
/// ID-token verification, PKCE, nonce, state expiry, and replay protection are
/// enforced across the service, provider, and pending-state store.
///
/// `B`, `O`, and `S` are the application's auth, organization, and SSO stores.
/// The default protocol implementation is [`OpenIdConnectProvider`]; inject
/// [`crate::ConfiguredOpenIdConnectProvider`] (or another provider) with
/// [`SsoService::with_oidc_provider`] for a local development IdP or custom
/// deployment.
pub struct SsoService<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    store: Arc<S>,
    auth: Arc<AuthService<B>>,
    organizations: Arc<OrgService<O>>,
    cipher: ClientSecretCipher,
    clock: Arc<dyn Clock>,
    provider: Arc<dyn OidcProvider>,
    pending_ttl: Duration,
    #[cfg(feature = "audit")]
    audit: Option<AuditLog>,
}

impl<B, O, S> Clone for SsoService<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            auth: Arc::clone(&self.auth),
            organizations: Arc::clone(&self.organizations),
            cipher: self.cipher.clone(),
            clock: Arc::clone(&self.clock),
            provider: Arc::clone(&self.provider),
            pending_ttl: self.pending_ttl,
            #[cfg(feature = "audit")]
            audit: self.audit.clone(),
        }
    }
}

impl<B, O, S> SsoService<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    /// Create a service using the system clock, a ten-minute pending-state TTL,
    /// and the discovery-based [`OpenIdConnectProvider`].
    pub fn new(
        store: S,
        auth: Arc<AuthService<B>>,
        organizations: Arc<OrgService<O>>,
        cipher: ClientSecretCipher,
    ) -> Self {
        Self {
            store: Arc::new(store),
            auth,
            organizations,
            cipher,
            clock: Arc::new(SystemClock::new()),
            provider: Arc::new(OpenIdConnectProvider),
            pending_ttl: DEFAULT_PENDING_TTL,
            #[cfg(feature = "audit")]
            audit: None,
        }
    }

    /// Replace the clock used for pending-state expiry and connection
    /// timestamps.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Set the pending-login lifetime. Values are clamped to one second through
    /// one hour.
    pub fn with_pending_ttl(mut self, ttl: Duration) -> Self {
        self.pending_ttl = ttl.clamp(MIN_PENDING_TTL, MAX_PENDING_TTL);
        self
    }

    /// Replace the OIDC provider implementation.
    pub fn with_oidc_provider(mut self, provider: impl OidcProvider) -> Self {
        self.provider = Arc::new(provider);
        self
    }

    /// Add safe SSO audit events for connection, login, and membership actions.
    ///
    /// Events use stable actions (`sso.connection.create`, `sso.login.success`,
    /// `sso.membership.provision`, and similar), server-side ids, and role or
    /// reason metadata. They never include client secrets, state values, codes,
    /// tokens, nonces, PKCE verifiers, or email addresses.
    #[cfg(feature = "audit")]
    pub fn with_audit(mut self, sink: impl AuditSink + 'static) -> Self {
        self.audit = Some(AuditLog::new(sink));
        self
    }

    /// Borrow the application SSO store.
    pub fn store(&self) -> &Arc<S> {
        &self.store
    }

    /// Borrow the auth service used for account resolution.
    pub fn auth(&self) -> &Arc<AuthService<B>> {
        &self.auth
    }

    /// Borrow the organization service used for authorization and joining.
    pub fn organizations(&self) -> &Arc<OrgService<O>> {
        &self.organizations
    }

    /// The effective pending-login lifetime.
    pub fn pending_ttl(&self) -> Duration {
        self.pending_ttl
    }

    fn now(&self) -> u64 {
        self.clock.now_unix()
    }

    #[cfg(feature = "audit")]
    async fn record_audit(
        &self,
        actor: AuditActor,
        action: &str,
        outcome: AuditOutcome,
        target: Option<&str>,
        metadata: &[(&str, &str)],
    ) {
        let Some(audit) = &self.audit else {
            return;
        };
        let mut event = AuditEvent::new(actor, action, outcome);
        if let Some(target) = target {
            event = event.with_target(target);
        }
        for (key, value) in metadata {
            event = event.with_metadata(*key, *value);
        }
        audit.record(event).await;
    }

    async fn ensure_admin(
        &self,
        actor_id: &str,
        organization_id: &str,
        action: &str,
    ) -> SsoResult<Role> {
        #[cfg(not(feature = "audit"))]
        let _ = action;
        match self
            .organizations
            .membership(actor_id, organization_id)
            .await
        {
            Ok(membership) if membership.role.at_least(Role::Admin) => Ok(membership.role),
            Ok(_) => {
                #[cfg(feature = "audit")]
                self.record_audit(
                    AuditActor::User(actor_id.to_owned()),
                    action,
                    AuditOutcome::Denied,
                    None,
                    &[
                        ("organization_id", organization_id),
                        ("reason", "admin_required"),
                    ],
                )
                .await;
                Err(SsoError::forbidden(
                    "organization owner or admin role is required",
                ))
            }
            Err(error) if error.status() == StatusCode::NOT_FOUND => {
                #[cfg(feature = "audit")]
                self.record_audit(
                    AuditActor::User(actor_id.to_owned()),
                    action,
                    AuditOutcome::Denied,
                    None,
                    &[
                        ("organization_id", organization_id),
                        ("reason", "admin_required"),
                    ],
                )
                .await;
                Err(SsoError::forbidden(
                    "organization owner or admin role is required",
                ))
            }
            Err(_) => Err(SsoError::internal("organization authorization failed")),
        }
    }

    async fn load_for_admin(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
        action: &str,
    ) -> SsoResult<SsoConnectionRecord> {
        self.ensure_admin(actor_id, organization_id, action).await?;
        let Some(record) = self.store.find_connection(connection_id).await? else {
            return Err(SsoError::not_found("SSO connection not found"));
        };
        if record.connection.organization_id != organization_id {
            return Err(SsoError::not_found("SSO connection not found"));
        }
        Ok(record)
    }

    /// Create an SSO connection for an organization.
    ///
    /// The actor must be an owner or admin of `input.organization_id`. The
    /// client secret is encrypted before it reaches the store and is never
    /// returned. Validation rejects owner defaults, empty auto-join domains,
    /// non-loopback plain HTTP URLs, missing `email` scope, and malformed
    /// domains.
    pub async fn create_connection(
        &self,
        actor_id: &str,
        input: NewSsoConnection,
    ) -> SsoResult<SsoConnection> {
        let organization_id = input.organization_id.trim().to_owned();
        if organization_id.is_empty() {
            return Err(SsoError::invalid_input("organization id is required"));
        }
        self.ensure_admin(actor_id, &organization_id, "sso.connection.create")
            .await?;
        let client_secret = validate_client_secret(input.client_secret)?;
        let settings = validate_settings(RawConnectionSettings {
            display_name: input.display_name,
            issuer_url: input.issuer_url,
            client_id: input.client_id,
            redirect_uri: input.redirect_uri,
            scopes: input.scopes,
            allowed_email_domains: input.allowed_email_domains,
            auto_join: input.auto_join,
            default_role: input.default_role,
        })?;
        let now = self.now();
        let connection_id = Uuid::new_v4().to_string();
        let encrypted_secret = match client_secret {
            Some(secret) => Some(self.cipher.encrypt_client_secret(
                &organization_id,
                &connection_id,
                secret.expose_secret(),
            )?),
            None => None,
        };
        let connection = SsoConnection {
            id: connection_id,
            organization_id: organization_id.clone(),
            display_name: settings.display_name,
            issuer_url: settings.issuer_url,
            client_id: settings.client_id,
            redirect_uri: settings.redirect_uri,
            scopes: settings.scopes,
            allowed_email_domains: settings.allowed_email_domains,
            auto_join: settings.auto_join,
            default_role: settings.default_role,
            enabled: input.enabled,
            has_client_secret: encrypted_secret.is_some(),
            created_at: now,
            updated_at: now,
        };
        self.store
            .create_connection(SsoConnectionRecord {
                connection: connection.clone(),
                client_secret: encrypted_secret,
            })
            .await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::User(actor_id.to_owned()),
            "sso.connection.create",
            AuditOutcome::Success,
            Some(&connection.id),
            &[("organization_id", organization_id.as_str())],
        )
        .await;
        Ok(connection)
    }

    /// List connections in an organization. The actor must be an owner or
    /// admin. Returned records never include client secrets.
    pub async fn list_connections(
        &self,
        actor_id: &str,
        organization_id: &str,
    ) -> SsoResult<Vec<SsoConnection>> {
        self.ensure_admin(actor_id, organization_id, "sso.connection.list")
            .await?;
        let records = self.store.list_connections(organization_id).await?;
        Ok(records
            .into_iter()
            .map(|record| record.connection)
            .collect())
    }

    /// Get one connection in an organization. The actor must be an owner or
    /// admin. The client secret is never returned.
    pub async fn get_connection(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
    ) -> SsoResult<SsoConnection> {
        self.load_for_admin(
            actor_id,
            organization_id,
            connection_id,
            "sso.connection.get",
        )
        .await
        .map(|record| record.connection)
    }

    /// Update a connection. Omitted fields keep their current values.
    ///
    /// The actor must be an owner or admin. Setting a new client secret
    /// encrypts it; setting `clear_client_secret` removes it and cannot be
    /// combined with a new secret. The merged configuration is fully
    /// revalidated.
    pub async fn update_connection(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
        input: UpdateSsoConnection,
    ) -> SsoResult<SsoConnection> {
        let existing = self
            .load_for_admin(
                actor_id,
                organization_id,
                connection_id,
                "sso.connection.update",
            )
            .await?;
        let UpdateSsoConnection {
            display_name,
            issuer_url,
            client_id,
            client_secret,
            clear_client_secret,
            redirect_uri,
            scopes,
            allowed_email_domains,
            auto_join,
            default_role,
        } = input;
        if clear_client_secret && client_secret.is_some() {
            return Err(SsoError::invalid_input(
                "clear_client_secret cannot be combined with a new client_secret",
            ));
        }
        let new_secret = validate_client_secret(client_secret)?;
        let SsoConnectionRecord {
            connection: current,
            client_secret: current_secret,
        } = existing;
        let settings = validate_settings(RawConnectionSettings {
            display_name: display_name.unwrap_or(current.display_name),
            issuer_url: issuer_url.unwrap_or(current.issuer_url),
            client_id: client_id.unwrap_or(current.client_id),
            redirect_uri: redirect_uri.unwrap_or(current.redirect_uri),
            scopes: scopes.unwrap_or(current.scopes),
            allowed_email_domains: allowed_email_domains.unwrap_or(current.allowed_email_domains),
            auto_join: auto_join.unwrap_or(current.auto_join),
            default_role: default_role.unwrap_or(current.default_role),
        })?;
        let now = self.now();
        let client_secret = match (new_secret, clear_client_secret) {
            (Some(secret), false) => Some(self.cipher.encrypt_client_secret(
                organization_id,
                connection_id,
                secret.expose_secret(),
            )?),
            (None, true) => None,
            (None, false) => current_secret,
            (Some(_), true) => {
                return Err(SsoError::invalid_input(
                    "clear_client_secret cannot be combined with a new client_secret",
                ));
            }
        };
        let connection = SsoConnection {
            id: current.id,
            organization_id: current.organization_id,
            display_name: settings.display_name,
            issuer_url: settings.issuer_url,
            client_id: settings.client_id,
            redirect_uri: settings.redirect_uri,
            scopes: settings.scopes,
            allowed_email_domains: settings.allowed_email_domains,
            auto_join: settings.auto_join,
            default_role: settings.default_role,
            enabled: current.enabled,
            has_client_secret: client_secret.is_some(),
            created_at: current.created_at,
            updated_at: now,
        };
        if !self
            .store
            .update_connection(SsoConnectionRecord {
                connection: connection.clone(),
                client_secret,
            })
            .await?
        {
            return Err(SsoError::not_found("SSO connection not found"));
        }
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::User(actor_id.to_owned()),
            "sso.connection.update",
            AuditOutcome::Success,
            Some(&connection.id),
            &[("organization_id", organization_id)],
        )
        .await;
        Ok(connection)
    }

    /// Enable or disable a connection. The actor must be an owner or admin.
    pub async fn set_connection_enabled(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
        enabled: bool,
    ) -> SsoResult<SsoConnection> {
        let action = if enabled {
            "sso.connection.enable"
        } else {
            "sso.connection.disable"
        };
        let existing = self
            .load_for_admin(actor_id, organization_id, connection_id, action)
            .await?;
        let SsoConnectionRecord {
            mut connection,
            client_secret,
        } = existing;
        let changed = connection.enabled != enabled;
        if changed {
            let now = self.now();
            connection.enabled = enabled;
            connection.updated_at = now;
            if !self
                .store
                .update_connection(SsoConnectionRecord {
                    connection: connection.clone(),
                    client_secret,
                })
                .await?
            {
                return Err(SsoError::not_found("SSO connection not found"));
            }
        }
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::User(actor_id.to_owned()),
            action,
            AuditOutcome::Success,
            Some(&connection.id),
            &[("organization_id", organization_id)],
        )
        .await;
        Ok(connection)
    }

    /// Enable a connection.
    pub async fn enable_connection(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
    ) -> SsoResult<SsoConnection> {
        self.set_connection_enabled(actor_id, organization_id, connection_id, true)
            .await
    }

    /// Disable a connection.
    pub async fn disable_connection(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
    ) -> SsoResult<SsoConnection> {
        self.set_connection_enabled(actor_id, organization_id, connection_id, false)
            .await
    }

    /// Delete a connection from an organization. The actor must be an owner or
    /// admin.
    pub async fn delete_connection(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
    ) -> SsoResult<()> {
        self.ensure_admin(actor_id, organization_id, "sso.connection.delete")
            .await?;
        if !self
            .store
            .delete_connection(organization_id, connection_id)
            .await?
        {
            return Err(SsoError::not_found("SSO connection not found"));
        }
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::User(actor_id.to_owned()),
            "sso.connection.delete",
            AuditOutcome::Success,
            Some(connection_id),
            &[("organization_id", organization_id)],
        )
        .await;
        Ok(())
    }

    /// Resolve exactly one enabled connection for an organization and an email
    /// address's domain.
    ///
    /// This is a login-routing helper. The email is not verified here and the
    /// result is never proof that the user owns the address; the callback must
    /// still validate the verified ID-token email. Connections without allowed
    /// domains are excluded. More than one matching connection returns an
    /// explicit ambiguity conflict.
    pub async fn discover(&self, organization_id: &str, email: &str) -> SsoResult<SsoConnection> {
        let domain = email_domain(email)
            .ok_or_else(|| SsoError::not_found("no SSO connection matches this email domain"))?;
        self.discover_by_domain(organization_id, &domain).await
    }

    /// Resolve exactly one enabled connection for an email domain in an
    /// organization.
    ///
    /// Use this after the application has verified an email address, or as a
    /// routing hint. It does not prove ownership of an address; the callback
    /// still validates the provider's verified email and domain. Connections
    /// without allowed domains are excluded and multiple matches return an
    /// explicit ambiguity conflict.
    pub async fn discover_by_domain(
        &self,
        organization_id: &str,
        domain: &str,
    ) -> SsoResult<SsoConnection> {
        let domain = validate_domain(domain)?;
        let records = self.store.list_connections(organization_id).await?;
        let mut matches = records
            .into_iter()
            .filter(|record| connection_matches_domain(&record.connection, &domain))
            .map(|record| record.connection)
            .collect::<Vec<_>>();
        match matches.len() {
            0 => Err(SsoError::not_found(
                "no SSO connection matches this email domain",
            )),
            1 => Ok(matches.remove(0)),
            _ => Err(SsoError::conflict(
                "multiple SSO connections match this email domain for the organization",
            )),
        }
    }

    /// Resolve exactly one enabled connection for an email domain across all
    /// organizations.
    ///
    /// This convenience helper is intended for email-first login screens. A
    /// domain shared by multiple connections or organizations returns an
    /// explicit ambiguity conflict; the application should then ask the user
    /// for their organization. The email is not verified here.
    pub async fn discover_by_email(&self, email: &str) -> SsoResult<SsoConnection> {
        let domain = email_domain(email)
            .ok_or_else(|| SsoError::not_found("no SSO connection matches this email domain"))?;
        let records = self.store.list_enabled_connections().await?;
        let mut matches = records
            .into_iter()
            .filter(|record| connection_matches_domain(&record.connection, &domain))
            .map(|record| record.connection)
            .collect::<Vec<_>>();
        match matches.len() {
            0 => Err(SsoError::not_found(
                "no SSO connection matches this email domain",
            )),
            1 => Ok(matches.remove(0)),
            _ => Err(SsoError::conflict(
                "multiple SSO connections match this email domain",
            )),
        }
    }

    /// Start an authorization-code + PKCE + state + nonce login for one
    /// connection.
    ///
    /// The state value is returned once and only its SHA-256 digest is stored.
    /// The pending record binds the connection, organization, nonce, and PKCE
    /// verifier and expires after the configured TTL.
    pub async fn start(&self, connection_id: &str) -> SsoResult<SsoStart> {
        let Some(record) = self.store.find_connection(connection_id).await? else {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                None,
                &[("reason", "connection_unavailable")],
            )
            .await;
            return Err(SsoError::not_found("SSO connection is not available"));
        };
        let connection = record.connection;
        if !connection.enabled {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                Some(&connection.id),
                &[
                    ("organization_id", connection.organization_id.as_str()),
                    ("reason", "connection_disabled"),
                ],
            )
            .await;
            return Err(SsoError::not_found("SSO connection is not available"));
        }
        let state = URL_SAFE_NO_PAD.encode(random_array::<PENDING_STATE_BYTES>());
        let state_hash = pending_state_hash(&state);
        let authorization = match self
            .provider
            .authorization_request(&connection, &state)
            .await
        {
            Ok(authorization) => authorization,
            Err(error) => {
                #[cfg(feature = "audit")]
                {
                    let outcome = if error.status() == StatusCode::BAD_GATEWAY {
                        AuditOutcome::Failure
                    } else {
                        AuditOutcome::Denied
                    };
                    self.record_audit(
                        AuditActor::Anonymous,
                        "sso.login.failed",
                        outcome,
                        Some(&connection.id),
                        &[
                            ("organization_id", connection.organization_id.as_str()),
                            ("reason", "provider_error"),
                        ],
                    )
                    .await;
                }
                return Err(error);
            }
        };
        let sealed = match self.cipher.seal_pending(
            &connection.id,
            &state_hash,
            &authorization.nonce,
            &authorization.pkce_verifier,
        ) {
            Ok(sealed) => sealed,
            Err(error) => {
                #[cfg(feature = "audit")]
                self.record_audit(
                    AuditActor::Anonymous,
                    "sso.login.failed",
                    AuditOutcome::Failure,
                    Some(&connection.id),
                    &[
                        ("organization_id", connection.organization_id.as_str()),
                        ("reason", "state_encryption_failed"),
                    ],
                )
                .await;
                return Err(error);
            }
        };
        let now = self.now();
        let pending = PendingSsoLogin {
            connection_id: connection.id.clone(),
            organization_id: connection.organization_id.clone(),
            sealed,
            created_at: now,
            expires_at: now.saturating_add(self.pending_ttl.as_secs()),
        };
        #[cfg(not(feature = "audit"))]
        self.store.insert_pending(&state_hash, pending, now).await?;
        #[cfg(feature = "audit")]
        if let Err(error) = self.store.insert_pending(&state_hash, pending, now).await {
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.failed",
                AuditOutcome::Failure,
                Some(&connection.id),
                &[
                    ("organization_id", connection.organization_id.as_str()),
                    ("reason", "state_store_unavailable"),
                ],
            )
            .await;
            return Err(error);
        }
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::Anonymous,
            "sso.login.start",
            AuditOutcome::Success,
            Some(&connection.id),
            &[("organization_id", connection.organization_id.as_str())],
        )
        .await;
        Ok(SsoStart {
            authorization_url: authorization.authorization_url,
            state,
        })
    }

    /// Complete a callback for a connection.
    ///
    /// The one-time state is consumed atomically before any provider or account
    /// work. The connection is resolved from the server-side pending record,
    /// never from a client-supplied organization id. The provider must verify
    /// the ID token and nonce. The verified email must be present and verified,
    /// and its domain must be allowed when the connection has a domain list.
    ///
    /// The account is resolved or provisioned through
    /// [`AuthService::external_login`] using the connection-scoped provider key
    /// `sso:{connection_id}`. Automatic organization joining happens only when
    /// the connection is enabled, `auto_join` is true, and a verified email
    /// domain is present in the connection's allowed list. Existing memberships
    /// are returned unchanged; the configured default role never overrides an
    /// existing role and can never be the owner role.
    pub async fn complete(
        &self,
        connection_id: &str,
        code: &str,
        state: &str,
    ) -> SsoResult<SsoLogin> {
        if code.trim().is_empty() {
            return Err(SsoError::invalid_input("authorization code is required"));
        }
        if state.trim().is_empty() {
            return Err(SsoError::invalid_input("state is required"));
        }
        let now = self.now();
        let state_hash = pending_state_hash(state);
        let Some(pending) = self.store.consume_pending(&state_hash, now).await? else {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                None,
                &[("reason", "invalid_or_expired_state")],
            )
            .await;
            return Err(SsoError::unauthorized(
                "SSO login state is invalid or expired",
            ));
        };
        if pending.connection_id != connection_id || pending.expires_at <= now {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                Some(&pending.connection_id),
                &[("reason", "state_connection_mismatch")],
            )
            .await;
            return Err(SsoError::unauthorized(
                "SSO login state is invalid or expired",
            ));
        }
        let Some(record) = self.store.find_connection(&pending.connection_id).await? else {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                Some(&pending.connection_id),
                &[("reason", "connection_unavailable")],
            )
            .await;
            return Err(SsoError::unauthorized("SSO login could not be completed"));
        };
        let connection = record.connection;
        if !connection.enabled || connection.organization_id != pending.organization_id {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                Some(&connection.id),
                &[
                    ("organization_id", connection.organization_id.as_str()),
                    ("reason", "connection_unavailable"),
                ],
            )
            .await;
            return Err(SsoError::unauthorized("SSO login could not be completed"));
        }
        let (nonce, pkce_verifier) =
            match self
                .cipher
                .open_pending(&connection.id, &state_hash, &pending.sealed)
            {
                Ok(values) => values,
                Err(_) => {
                    #[cfg(feature = "audit")]
                    self.record_audit(
                        AuditActor::Anonymous,
                        "sso.login.denied",
                        AuditOutcome::Denied,
                        Some(&connection.id),
                        &[
                            ("organization_id", connection.organization_id.as_str()),
                            ("reason", "invalid_pending_state"),
                        ],
                    )
                    .await;
                    return Err(SsoError::unauthorized(
                        "SSO login state is invalid or expired",
                    ));
                }
            };
        let client_secret = match record.client_secret {
            Some(secret) => match self.cipher.decrypt_client_secret(
                &connection.organization_id,
                &connection.id,
                &secret,
            ) {
                Ok(secret) => Some(secret),
                Err(_) => {
                    #[cfg(feature = "audit")]
                    self.record_audit(
                        AuditActor::Anonymous,
                        "sso.login.failed",
                        AuditOutcome::Failure,
                        Some(&connection.id),
                        &[
                            ("organization_id", connection.organization_id.as_str()),
                            ("reason", "credentials_unavailable"),
                        ],
                    )
                    .await;
                    return Err(SsoError::internal(
                        "SSO connection credentials are unavailable",
                    ));
                }
            },
            None => None,
        };
        let identity = match self
            .provider
            .exchange_code(
                &connection,
                client_secret.as_deref(),
                code,
                &pkce_verifier,
                &nonce,
            )
            .await
        {
            Ok(identity) => identity,
            Err(error) => {
                #[cfg(feature = "audit")]
                {
                    let outcome = if error.status() == StatusCode::UNAUTHORIZED {
                        AuditOutcome::Denied
                    } else {
                        AuditOutcome::Failure
                    };
                    let reason = if error.status() == StatusCode::UNAUTHORIZED {
                        "provider_rejected"
                    } else {
                        "provider_unavailable"
                    };
                    self.record_audit(
                        AuditActor::Anonymous,
                        "sso.login.failed",
                        outcome,
                        Some(&connection.id),
                        &[
                            ("organization_id", connection.organization_id.as_str()),
                            ("reason", reason),
                        ],
                    )
                    .await;
                }
                return Err(error);
            }
        };
        let subject = identity.subject.trim();
        if subject.is_empty()
            || subject.len() > MAX_SUBJECT_LEN
            || subject.chars().any(char::is_control)
        {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                Some(&connection.id),
                &[
                    ("organization_id", connection.organization_id.as_str()),
                    ("reason", "missing_subject"),
                ],
            )
            .await;
            return Err(SsoError::forbidden("SSO identity is incomplete"));
        }
        let email = identity
            .email
            .as_deref()
            .map(str::trim)
            .filter(|email| !email.is_empty() && email.len() <= MAX_EMAIL_LEN);
        let Some(email) = email else {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                Some(&connection.id),
                &[
                    ("organization_id", connection.organization_id.as_str()),
                    ("reason", "missing_email"),
                ],
            )
            .await;
            return Err(SsoError::forbidden(
                "SSO provider did not supply a verified email address",
            ));
        };
        if !identity.email_verified {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                Some(&connection.id),
                &[
                    ("organization_id", connection.organization_id.as_str()),
                    ("reason", "email_not_verified"),
                ],
            )
            .await;
            return Err(SsoError::forbidden(
                "SSO provider did not verify the email address",
            ));
        }
        let Some(domain) = email_domain(email) else {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                Some(&connection.id),
                &[
                    ("organization_id", connection.organization_id.as_str()),
                    ("reason", "invalid_email"),
                ],
            )
            .await;
            return Err(SsoError::forbidden("SSO email address is invalid"));
        };
        if !connection.allowed_email_domains.is_empty()
            && !connection
                .allowed_email_domains
                .iter()
                .any(|allowed| allowed == &domain)
        {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::Anonymous,
                "sso.login.denied",
                AuditOutcome::Denied,
                Some(&connection.id),
                &[
                    ("organization_id", connection.organization_id.as_str()),
                    ("reason", "domain_not_allowed"),
                ],
            )
            .await;
            return Err(SsoError::forbidden(
                "email domain is not allowed for this SSO connection",
            ));
        }
        let provider_key = format!("sso:{}", connection.id);
        let user = match self
            .auth
            .external_login(&provider_key, subject, Some(email), true)
            .await
        {
            Ok(user) => user,
            Err(error) => {
                let sso_error = map_auth_error(error);
                #[cfg(feature = "audit")]
                self.record_audit(
                    AuditActor::Anonymous,
                    "sso.login.denied",
                    AuditOutcome::Denied,
                    Some(&connection.id),
                    &[
                        ("organization_id", connection.organization_id.as_str()),
                        ("reason", "account_not_allowed"),
                    ],
                )
                .await;
                return Err(sso_error);
            }
        };
        let mut membership: Option<Membership> = None;
        let mut provisioned = false;
        if connection.auto_join && !connection.allowed_email_domains.is_empty() {
            match self
                .organizations
                .provision_membership(
                    &connection.organization_id,
                    &user.id,
                    connection.default_role,
                )
                .await
            {
                Ok((joined, created)) => {
                    provisioned = created;
                    membership = Some(joined);
                    if created {
                        #[cfg(feature = "audit")]
                        self.record_audit(
                            AuditActor::User(user.id.clone()),
                            "sso.membership.provision",
                            AuditOutcome::Success,
                            Some(&connection.organization_id),
                            &[
                                ("connection_id", connection.id.as_str()),
                                ("role", connection.default_role.as_str()),
                            ],
                        )
                        .await;
                    }
                }
                Err(error) => {
                    #[cfg(feature = "audit")]
                    self.record_audit(
                        AuditActor::Anonymous,
                        "sso.login.failed",
                        AuditOutcome::Failure,
                        Some(&connection.id),
                        &[
                            ("organization_id", connection.organization_id.as_str()),
                            ("reason", "membership_unavailable"),
                        ],
                    )
                    .await;
                    return Err(map_org_error(error));
                }
            }
        }
        #[cfg(feature = "audit")]
        {
            let joined = if provisioned { "true" } else { "false" };
            let role = membership
                .as_ref()
                .map(|membership| membership.role.as_str())
                .unwrap_or("none");
            self.record_audit(
                AuditActor::User(user.id.clone()),
                "sso.login.success",
                AuditOutcome::Success,
                Some(&connection.id),
                &[
                    ("organization_id", connection.organization_id.as_str()),
                    ("joined", joined),
                    ("role", role),
                ],
            )
            .await;
        }
        Ok(SsoLogin {
            user,
            connection,
            membership,
            provisioned,
        })
    }
}

struct RawConnectionSettings {
    display_name: String,
    issuer_url: String,
    client_id: String,
    redirect_uri: String,
    scopes: Vec<String>,
    allowed_email_domains: Vec<String>,
    auto_join: bool,
    default_role: Role,
}

struct ConnectionSettings {
    display_name: String,
    issuer_url: String,
    client_id: String,
    redirect_uri: String,
    scopes: Vec<String>,
    allowed_email_domains: Vec<String>,
    auto_join: bool,
    default_role: Role,
}

fn validate_settings(raw: RawConnectionSettings) -> SsoResult<ConnectionSettings> {
    let RawConnectionSettings {
        display_name,
        issuer_url,
        client_id,
        redirect_uri,
        scopes,
        allowed_email_domains,
        auto_join,
        default_role,
    } = raw;
    if default_role == Role::Owner {
        return Err(SsoError::invalid_input(
            "SSO auto-join cannot grant the owner role",
        ));
    }
    let display_name = display_name.trim();
    if display_name.is_empty() {
        return Err(SsoError::invalid_input("display name is required"));
    }
    if display_name.len() > MAX_DISPLAY_NAME_LEN || display_name.chars().any(char::is_control) {
        return Err(SsoError::invalid_input("display name is invalid"));
    }
    let client_id = client_id.trim();
    if client_id.is_empty() || client_id.len() > MAX_CLIENT_ID_LEN {
        return Err(SsoError::invalid_input("client id is invalid"));
    }
    if client_id.chars().any(char::is_control) {
        return Err(SsoError::invalid_input("client id is invalid"));
    }
    let issuer_url = validate_url("issuer URL", &issuer_url, false, true)?;
    let redirect_uri = validate_url("redirect URI", &redirect_uri, true, false)?;
    let scopes = validate_scopes(scopes)?;
    let allowed_email_domains = validate_domains(allowed_email_domains)?;
    if auto_join && allowed_email_domains.is_empty() {
        return Err(SsoError::invalid_input(
            "auto_join requires at least one allowed email domain",
        ));
    }
    Ok(ConnectionSettings {
        display_name: display_name.to_owned(),
        issuer_url,
        client_id: client_id.to_owned(),
        redirect_uri,
        scopes,
        allowed_email_domains,
        auto_join,
        default_role,
    })
}

fn validate_client_secret(secret: Option<ClientSecret>) -> SsoResult<Option<ClientSecret>> {
    match secret {
        Some(secret) if secret.expose_secret().is_empty() => {
            Err(SsoError::invalid_input("client secret must not be empty"))
        }
        Some(secret) if secret.expose_secret().len() > MAX_CLIENT_SECRET_LEN => {
            Err(SsoError::invalid_input("client secret is too long"))
        }
        other => Ok(other),
    }
}

fn validate_scopes(scopes: Vec<String>) -> SsoResult<Vec<String>> {
    let mut normalized = Vec::new();
    for raw in scopes {
        let scope = raw.trim();
        if scope.is_empty()
            || scope.len() > MAX_SCOPE_LEN
            || scope
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(SsoError::invalid_input("SSO scope is invalid"));
        }
        if scope == "openid" {
            continue;
        }
        if !normalized.iter().any(|existing| existing == scope) {
            normalized.push(scope.to_owned());
        }
    }
    if normalized.is_empty() {
        normalized = DEFAULT_SCOPES
            .iter()
            .map(|scope| (*scope).to_owned())
            .collect();
    }
    if !normalized.iter().any(|scope| scope == "email") {
        return Err(SsoError::invalid_input("SSO scopes must include email"));
    }
    Ok(normalized)
}

fn validate_domains(domains: Vec<String>) -> SsoResult<Vec<String>> {
    let mut normalized = Vec::new();
    for raw in domains {
        let domain = validate_domain(&raw)?;
        if !normalized.iter().any(|existing| existing == &domain) {
            normalized.push(domain);
        }
    }
    normalized.sort();
    Ok(normalized)
}

fn validate_domain(raw: &str) -> SsoResult<String> {
    let domain = raw
        .trim()
        .trim_start_matches('@')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if domain.is_empty() || domain.len() > MAX_DOMAIN_LEN {
        return Err(SsoError::invalid_input("email domain is invalid"));
    }
    for label in domain.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(SsoError::invalid_input("email domain is invalid"));
        }
        let bytes = label.as_bytes();
        if !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
            || !bytes.last().is_some_and(u8::is_ascii_alphanumeric)
            || !bytes
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        {
            return Err(SsoError::invalid_input("email domain is invalid"));
        }
    }
    Ok(domain)
}

fn email_domain(email: &str) -> Option<String> {
    let (local, domain) = email.trim().rsplit_once('@')?;
    if local.is_empty() {
        return None;
    }
    validate_domain(domain).ok()
}

fn connection_matches_domain(connection: &SsoConnection, domain: &str) -> bool {
    connection.enabled
        && !connection.allowed_email_domains.is_empty()
        && connection
            .allowed_email_domains
            .iter()
            .any(|allowed| allowed == domain)
}

fn validate_url(
    field: &str,
    raw: &str,
    allow_query: bool,
    require_public_address: bool,
) -> SsoResult<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_URL_LEN {
        return Err(SsoError::invalid_input(format!("{field} is invalid")));
    }
    let url =
        Url::parse(raw).map_err(|_| SsoError::invalid_input(format!("{field} is invalid")))?;
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || (!allow_query && url.query().is_some())
    {
        return Err(SsoError::invalid_input(format!("{field} is invalid")));
    }
    if require_public_address
        && let Some(host) = url.host_str()
        && let Ok(address) = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
        && !address.is_loopback()
        && !is_public_ip(&address)
    {
        return Err(SsoError::invalid_input(format!(
            "{field} must use a public address"
        )));
    }
    let secure = url.scheme() == "https" || (url.scheme() == "http" && is_loopback(&url));
    if !secure {
        return Err(SsoError::invalid_input(format!(
            "{field} must use https (plain http is allowed only for loopback hosts)"
        )));
    }
    Ok(raw.to_owned())
}

fn is_loopback(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

fn map_org_error(error: OrgError) -> SsoError {
    match error.status() {
        StatusCode::FORBIDDEN => SsoError::forbidden(error.detail().to_owned()),
        StatusCode::NOT_FOUND => SsoError::not_found(error.detail().to_owned()),
        StatusCode::CONFLICT => SsoError::conflict(error.detail().to_owned()),
        StatusCode::BAD_REQUEST => SsoError::invalid_input(error.detail().to_owned()),
        _ => SsoError::internal("organization operation failed"),
    }
}

fn map_auth_error(error: AuthError) -> SsoError {
    match error.status() {
        StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED | StatusCode::BAD_REQUEST => {
            SsoError::forbidden("SSO account is not allowed")
        }
        _ => SsoError::internal("SSO account provisioning failed"),
    }
}
