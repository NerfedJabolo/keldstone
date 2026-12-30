//! Per-organization SAML connection management and Web SSO orchestration.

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
use samael::Binding;
use samael::service_provider::ExpectedRequest;
use uuid::Uuid;

use crate::error::{SamlError, SamlResult};
use crate::limits::{MAX_ASSERTION_ID_LEN, MAX_RELAY_STATE_LEN, MAX_SUBJECT_LEN};
use crate::model::{
    NewSamlConnection, PendingSamlLogin, SamlConnection, SamlConnectionRecord, SamlLogin,
    SamlStart, UpdateSamlConnection,
};
use crate::protocol::{
    DEFAULT_MAX_CLOCK_SKEW, MAX_MAX_CLOCK_SKEW, is_valid_request_id, metadata_xml_for,
    service_provider_for, timestamp_from_unix, unix_seconds_ceil, validate_idp_metadata,
};
use crate::random::random_array;
use crate::store::SamlStore;
use crate::util::pending_state_hash;
use crate::validation::{
    RawConnectionFields, ValidEmail, validate_connection_fields, validate_connection_id,
    validate_email,
};

/// Default pending-login lifetime: ten minutes.
pub const DEFAULT_PENDING_TTL: Duration = Duration::from_secs(10 * 60);
/// Minimum pending-login lifetime accepted by [`SamlService::with_pending_ttl`].
pub const MIN_PENDING_TTL: Duration = Duration::from_secs(1);
/// Maximum pending-login lifetime accepted by [`SamlService::with_pending_ttl`].
pub const MAX_PENDING_TTL: Duration = Duration::from_secs(60 * 60);

const PENDING_STATE_BYTES: usize = 32;

/// SAML Web SSO connection management and SP-initiated login service.
///
/// The service checks organization admin/owner roles through the supplied
/// [`OrgService`], validates and stores IdP metadata, builds a samael service
/// provider per connection for each login operation, and delegates account
/// resolution to [`AuthService::external_login`]. Pending state is consumed
/// atomically, responses are verified against the pending request id, and
/// accepted assertion ids are persisted in the replay store until the assertion
/// can no longer be replayed.
///
/// `B`, `O`, and `S` are the application's auth, organization, and SAML stores.
#[allow(clippy::struct_field_names)]
pub struct SamlService<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    store: Arc<S>,
    auth: Arc<AuthService<B>>,
    organizations: Arc<OrgService<O>>,
    clock: Arc<dyn Clock>,
    pending_ttl: Duration,
    max_clock_skew: Duration,
    require_assertions_signed: bool,
    #[cfg(feature = "audit")]
    audit: Option<AuditLog>,
}

impl<B, O, S> Clone for SamlService<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            auth: Arc::clone(&self.auth),
            organizations: Arc::clone(&self.organizations),
            clock: Arc::clone(&self.clock),
            pending_ttl: self.pending_ttl,
            max_clock_skew: self.max_clock_skew,
            require_assertions_signed: self.require_assertions_signed,
            #[cfg(feature = "audit")]
            audit: self.audit.clone(),
        }
    }
}

impl<B, O, S> SamlService<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    /// Create a service using the system clock, a ten-minute pending-state TTL,
    /// and samael's normal signature verification policy.
    pub fn new(store: S, auth: Arc<AuthService<B>>, organizations: Arc<OrgService<O>>) -> Self {
        Self {
            store: Arc::new(store),
            auth,
            organizations,
            clock: Arc::new(SystemClock::new()),
            pending_ttl: DEFAULT_PENDING_TTL,
            max_clock_skew: DEFAULT_MAX_CLOCK_SKEW,
            require_assertions_signed: false,
            #[cfg(feature = "audit")]
            audit: None,
        }
    }

    /// Replace the clock used for pending-state expiry, metadata expiry checks,
    /// response verification, and connection timestamps.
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

    /// Set the symmetric SAML clock-skew tolerance. Values are clamped to zero
    /// through ten minutes. The default is 180 seconds.
    pub fn with_max_clock_skew(mut self, skew: Duration) -> Self {
        self.max_clock_skew = skew.min(MAX_MAX_CLOCK_SKEW);
        self
    }

    /// Require a verified signature on each accepted Assertion itself, in
    /// addition to samael's normal verification (which accepts a signed outer
    /// Response covering an unsigned Assertion).
    ///
    /// This is an optional stricter runtime policy and defaults to `false`.
    /// SP metadata always advertises `WantAssertionsSigned="true"`.
    pub fn with_require_assertions_signed(mut self, require: bool) -> Self {
        self.require_assertions_signed = require;
        self
    }

    /// Add safe SAML audit events for connection, login, and membership actions.
    ///
    /// Events use stable `saml.*` actions, server-side ids, and role or reason
    /// metadata. They never include assertion XML, request or assertion ids,
    /// RelayState values, emails, names, or other assertion payloads.
    #[cfg(feature = "audit")]
    pub fn with_audit(mut self, sink: impl AuditSink + 'static) -> Self {
        self.audit = Some(AuditLog::new(sink));
        self
    }

    /// Borrow the application SAML store.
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

    /// The effective symmetric SAML clock-skew tolerance.
    pub fn max_clock_skew(&self) -> Duration {
        self.max_clock_skew
    }

    /// Whether every accepted Assertion must carry its own verified signature.
    pub fn requires_assertions_signed(&self) -> bool {
        self.require_assertions_signed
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

    async fn audit_login_denied(&self, connection: Option<&SamlConnection>, reason: &str) {
        #[cfg(feature = "audit")]
        {
            let mut metadata = Vec::with_capacity(2);
            if let Some(connection) = connection {
                metadata.push(("organization_id", connection.organization_id.as_str()));
            }
            metadata.push(("reason", reason));
            self.record_audit(
                AuditActor::Anonymous,
                "saml.login.denied",
                AuditOutcome::Denied,
                connection.map(|connection| connection.id.as_str()),
                &metadata,
            )
            .await;
        }
        #[cfg(not(feature = "audit"))]
        let _ = (connection, reason);
    }

    async fn audit_login_failed(&self, connection: Option<&SamlConnection>, reason: &str) {
        #[cfg(feature = "audit")]
        {
            let mut metadata = Vec::with_capacity(2);
            if let Some(connection) = connection {
                metadata.push(("organization_id", connection.organization_id.as_str()));
            }
            metadata.push(("reason", reason));
            self.record_audit(
                AuditActor::Anonymous,
                "saml.login.failed",
                AuditOutcome::Failure,
                connection.map(|connection| connection.id.as_str()),
                &metadata,
            )
            .await;
        }
        #[cfg(not(feature = "audit"))]
        let _ = (connection, reason);
    }

    async fn ensure_admin(
        &self,
        actor_id: &str,
        organization_id: &str,
        action: &str,
    ) -> SamlResult<Role> {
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
                Err(SamlError::forbidden(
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
                Err(SamlError::forbidden(
                    "organization owner or admin role is required",
                ))
            }
            Err(_) => Err(SamlError::internal("organization authorization failed")),
        }
    }

    async fn load_for_admin(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
        action: &str,
    ) -> SamlResult<SamlConnectionRecord> {
        self.ensure_admin(actor_id, organization_id, action).await?;
        let Some(record) = self.store.find_connection(connection_id).await? else {
            return Err(SamlError::not_found("SAML connection not found"));
        };
        if record.connection.organization_id != organization_id {
            return Err(SamlError::not_found("SAML connection not found"));
        }
        Ok(record)
    }

    /// Create a SAML connection for an organization.
    ///
    /// The service generates a UUID v4 connection id; use
    /// [`SamlService::create_connection_with_id`] when the application must
    /// embed the id in `acs_url`. The actor must be an owner or admin of
    /// `input.organization_id`. IdP
    /// metadata is parsed with samael, must contain a signing certificate and
    /// an unexpired HTTP-Redirect SSO endpoint at the current injected-clock
    /// time, and is stored verbatim. The metadata is not fetched from a URL and
    /// metadata signatures are not verified; administrators establish metadata
    /// trust out of band.
    pub async fn create_connection(
        &self,
        actor_id: &str,
        input: NewSamlConnection,
    ) -> SamlResult<SamlConnection> {
        self.create_connection_inner(actor_id, None, input).await
    }

    /// Create a connection with an application-chosen connection id.
    ///
    /// The id must be 1 to 64 ASCII alphanumeric characters, `-`, or `_`. This
    /// lets the application construct the per-connection ACS URL before calling
    /// the service. The actor must be an owner or admin of the connection's
    /// organization.
    pub async fn create_connection_with_id(
        &self,
        actor_id: &str,
        connection_id: &str,
        input: NewSamlConnection,
    ) -> SamlResult<SamlConnection> {
        self.create_connection_inner(actor_id, Some(connection_id.to_owned()), input)
            .await
    }

    async fn create_connection_inner(
        &self,
        actor_id: &str,
        connection_id: Option<String>,
        input: NewSamlConnection,
    ) -> SamlResult<SamlConnection> {
        let organization_id = input.organization_id.trim().to_owned();
        if organization_id.is_empty() {
            return Err(SamlError::invalid_input("organization id is required"));
        }
        self.ensure_admin(actor_id, &organization_id, "saml.connection.create")
            .await?;
        let connection_id = match connection_id {
            Some(raw) => Some(validate_connection_id(&raw)?),
            None => None,
        };
        let fields = validate_connection_fields(RawConnectionFields {
            display_name: input.display_name,
            sp_entity_id: input.sp_entity_id,
            acs_url: input.acs_url,
            allowed_email_domains: input.allowed_email_domains,
            auto_join: input.auto_join,
            default_role: input.default_role,
            email_attribute: input.email_attribute,
            name_id_format: input.name_id_format,
        })?;
        let now = self.now();
        let now_timestamp = timestamp_from_unix(now)?;
        let metadata = validate_idp_metadata(
            &input.idp_metadata_xml,
            &fields.sp_entity_id,
            &fields.acs_url,
            fields.name_id_format.as_deref(),
            self.max_clock_skew,
            self.require_assertions_signed,
            now_timestamp,
        )?;
        let connection_id = connection_id.unwrap_or_else(|| Uuid::new_v4().to_string());
        let connection = SamlConnection {
            id: connection_id,
            organization_id: organization_id.clone(),
            display_name: fields.display_name,
            idp_entity_id: metadata.idp_entity_id,
            idp_sso_url: metadata.idp_sso_url,
            sp_entity_id: fields.sp_entity_id,
            acs_url: fields.acs_url,
            allowed_email_domains: fields.allowed_email_domains,
            auto_join: fields.auto_join,
            default_role: fields.default_role,
            email_attribute: fields.email_attribute,
            name_id_format: fields.name_id_format,
            enabled: input.enabled,
            created_at: now,
            updated_at: now,
        };
        self.store
            .create_connection(SamlConnectionRecord {
                connection: connection.clone(),
                idp_metadata_xml: input.idp_metadata_xml,
            })
            .await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::User(actor_id.to_owned()),
            "saml.connection.create",
            AuditOutcome::Success,
            Some(&connection.id),
            &[("organization_id", organization_id.as_str())],
        )
        .await;
        Ok(connection)
    }

    /// List connections in an organization. The actor must be an owner or
    /// admin. Stored IdP metadata XML is never returned.
    pub async fn list_connections(
        &self,
        actor_id: &str,
        organization_id: &str,
    ) -> SamlResult<Vec<SamlConnection>> {
        self.ensure_admin(actor_id, organization_id, "saml.connection.list")
            .await?;
        let records = self.store.list_connections(organization_id).await?;
        Ok(records
            .into_iter()
            .map(|record| record.connection)
            .collect())
    }

    /// Get one connection in an organization. The actor must be an owner or
    /// admin. Stored IdP metadata XML is never returned.
    pub async fn get_connection(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
    ) -> SamlResult<SamlConnection> {
        self.load_for_admin(
            actor_id,
            organization_id,
            connection_id,
            "saml.connection.get",
        )
        .await
        .map(|record| record.connection)
    }

    /// Update a connection. Omitted fields keep their current values.
    ///
    /// The actor must be an owner or admin. A replacement metadata document is
    /// fully revalidated at the current injected-clock time. Clearing the
    /// NameID format cannot be combined with a new format.
    pub async fn update_connection(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
        input: UpdateSamlConnection,
    ) -> SamlResult<SamlConnection> {
        let existing = self
            .load_for_admin(
                actor_id,
                organization_id,
                connection_id,
                "saml.connection.update",
            )
            .await?;
        let UpdateSamlConnection {
            display_name,
            idp_metadata_xml,
            sp_entity_id,
            acs_url,
            allowed_email_domains,
            auto_join,
            default_role,
            email_attribute,
            name_id_format,
            clear_name_id_format,
        } = input;
        if clear_name_id_format && name_id_format.is_some() {
            return Err(SamlError::invalid_input(
                "clear_name_id_format cannot be combined with a new name_id_format",
            ));
        }
        let SamlConnectionRecord {
            connection: current,
            idp_metadata_xml: current_metadata,
        } = existing;
        let fields = validate_connection_fields(RawConnectionFields {
            display_name: display_name.unwrap_or(current.display_name),
            sp_entity_id: sp_entity_id.unwrap_or(current.sp_entity_id),
            acs_url: acs_url.unwrap_or(current.acs_url),
            allowed_email_domains: allowed_email_domains.unwrap_or(current.allowed_email_domains),
            auto_join: auto_join.unwrap_or(current.auto_join),
            default_role: default_role.unwrap_or(current.default_role),
            email_attribute: email_attribute.unwrap_or(current.email_attribute),
            name_id_format: if clear_name_id_format {
                None
            } else {
                name_id_format.or(current.name_id_format)
            },
        })?;
        let now = self.now();
        let (idp_entity_id, idp_sso_url, idp_metadata_xml) = if let Some(xml) = idp_metadata_xml {
            let now_timestamp = timestamp_from_unix(now)?;
            let metadata = validate_idp_metadata(
                &xml,
                &fields.sp_entity_id,
                &fields.acs_url,
                fields.name_id_format.as_deref(),
                self.max_clock_skew,
                self.require_assertions_signed,
                now_timestamp,
            )?;
            (metadata.idp_entity_id, metadata.idp_sso_url, xml)
        } else {
            (current.idp_entity_id, current.idp_sso_url, current_metadata)
        };
        let connection = SamlConnection {
            id: current.id,
            organization_id: current.organization_id,
            display_name: fields.display_name,
            idp_entity_id,
            idp_sso_url,
            sp_entity_id: fields.sp_entity_id,
            acs_url: fields.acs_url,
            allowed_email_domains: fields.allowed_email_domains,
            auto_join: fields.auto_join,
            default_role: fields.default_role,
            email_attribute: fields.email_attribute,
            name_id_format: fields.name_id_format,
            enabled: current.enabled,
            created_at: current.created_at,
            updated_at: now,
        };
        if !self
            .store
            .update_connection(SamlConnectionRecord {
                connection: connection.clone(),
                idp_metadata_xml,
            })
            .await?
        {
            return Err(SamlError::not_found("SAML connection not found"));
        }
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::User(actor_id.to_owned()),
            "saml.connection.update",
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
    ) -> SamlResult<SamlConnection> {
        let action = if enabled {
            "saml.connection.enable"
        } else {
            "saml.connection.disable"
        };
        let existing = self
            .load_for_admin(actor_id, organization_id, connection_id, action)
            .await?;
        let SamlConnectionRecord {
            mut connection,
            idp_metadata_xml,
        } = existing;
        let changed = connection.enabled != enabled;
        if changed {
            let now = self.now();
            connection.enabled = enabled;
            connection.updated_at = now;
            if !self
                .store
                .update_connection(SamlConnectionRecord {
                    connection: connection.clone(),
                    idp_metadata_xml,
                })
                .await?
            {
                return Err(SamlError::not_found("SAML connection not found"));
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
    ) -> SamlResult<SamlConnection> {
        self.set_connection_enabled(actor_id, organization_id, connection_id, true)
            .await
    }

    /// Disable a connection.
    pub async fn disable_connection(
        &self,
        actor_id: &str,
        organization_id: &str,
        connection_id: &str,
    ) -> SamlResult<SamlConnection> {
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
    ) -> SamlResult<()> {
        self.ensure_admin(actor_id, organization_id, "saml.connection.delete")
            .await?;
        if !self
            .store
            .delete_connection(organization_id, connection_id)
            .await?
        {
            return Err(SamlError::not_found("SAML connection not found"));
        }
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::User(actor_id.to_owned()),
            "saml.connection.delete",
            AuditOutcome::Success,
            Some(connection_id),
            &[("organization_id", organization_id)],
        )
        .await;
        Ok(())
    }

    /// Generate the service provider metadata XML for a connection.
    ///
    /// The metadata is unsigned and advertises only the HTTP-POST Assertion
    /// Consumer Service. It is available without authentication and for
    /// disabled connections so administrators can configure the IdP before
    /// enabling login. Unknown connection ids return not-found.
    pub async fn metadata_xml(&self, connection_id: &str) -> SamlResult<String> {
        let Some(record) = self.store.find_connection(connection_id).await? else {
            return Err(SamlError::not_found("SAML connection not found"));
        };
        let now = timestamp_from_unix(self.now())?;
        metadata_xml_for(
            &record.connection,
            self.max_clock_skew,
            self.require_assertions_signed,
            now,
        )
    }

    /// Start an SP-initiated SAML Web SSO login for one connection.
    ///
    /// The returned `relay_state` is a fresh 256-bit random value. Only its
    /// SHA-256 digest reaches the store. The pending record binds the connection,
    /// organization, and samael `AuthnRequest` id and expires after the
    /// configured TTL. The AuthnRequest is not signed and is sent with the
    /// HTTP-Redirect binding.
    pub async fn start(&self, connection_id: &str) -> SamlResult<SamlStart> {
        let Some(record) = self.store.find_connection(connection_id).await? else {
            self.audit_login_denied(None, "connection_unavailable")
                .await;
            return Err(SamlError::not_found("SAML connection is not available"));
        };
        let connection = record.connection.clone();
        if !connection.enabled {
            self.audit_login_denied(Some(&connection), "connection_disabled")
                .await;
            return Err(SamlError::not_found("SAML connection is not available"));
        }
        let now = self.now();
        let now_timestamp = match timestamp_from_unix(now) {
            Ok(now) => now,
            Err(error) => {
                self.audit_login_failed(Some(&connection), "clock_unavailable")
                    .await;
                return Err(error);
            }
        };
        let service_provider = match service_provider_for(
            &record,
            self.max_clock_skew,
            self.require_assertions_signed,
        ) {
            Ok(service_provider) => service_provider,
            Err(error) => {
                self.audit_login_failed(Some(&connection), "provider_unavailable")
                    .await;
                return Err(error);
            }
        };
        let Some(idp_sso_url) =
            service_provider.idp_sso_url_at(Binding::HttpRedirect, now_timestamp)
        else {
            self.audit_login_failed(Some(&connection), "provider_unavailable")
                .await;
            return Err(SamlError::bad_gateway(
                "SAML identity provider is unavailable",
            ));
        };
        let idp_sso_url = match crate::validation::validate_endpoint_url(
            "IdP SingleSignOnService URL",
            idp_sso_url,
        ) {
            Ok(url) => url,
            Err(_) => {
                self.audit_login_failed(Some(&connection), "provider_unavailable")
                    .await;
                return Err(SamlError::bad_gateway(
                    "SAML identity provider is unavailable",
                ));
            }
        };
        let authn_request =
            match service_provider.make_authn_request_at(&idp_sso_url, now_timestamp) {
                Ok(request) => request,
                Err(_) => {
                    self.audit_login_failed(Some(&connection), "provider_unavailable")
                        .await;
                    return Err(SamlError::bad_gateway(
                        "SAML identity provider is unavailable",
                    ));
                }
            };
        let request_id = authn_request.id.clone();
        if !is_valid_request_id(&request_id) {
            self.audit_login_failed(Some(&connection), "request_invalid")
                .await;
            return Err(SamlError::internal("SAML request id is invalid"));
        }
        let state = URL_SAFE_NO_PAD.encode(random_array::<PENDING_STATE_BYTES>());
        let state_hash = pending_state_hash(&state);
        let authorization_url =
            match service_provider.redirect_authn_request(&authn_request, &state) {
                Ok(url) => url,
                Err(_) => {
                    self.audit_login_failed(Some(&connection), "provider_unavailable")
                        .await;
                    return Err(SamlError::bad_gateway(
                        "SAML identity provider is unavailable",
                    ));
                }
            };
        let pending = PendingSamlLogin {
            connection_id: connection.id.clone(),
            organization_id: connection.organization_id.clone(),
            request_id,
            created_at: now,
            expires_at: now.saturating_add(self.pending_ttl.as_secs()),
        };
        #[cfg(not(feature = "audit"))]
        self.store.insert_pending(&state_hash, pending, now).await?;
        #[cfg(feature = "audit")]
        if let Err(error) = self.store.insert_pending(&state_hash, pending, now).await {
            self.audit_login_failed(Some(&connection), "state_store_unavailable")
                .await;
            return Err(error);
        }
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::Anonymous,
            "saml.login.start",
            AuditOutcome::Success,
            Some(&connection.id),
            &[("organization_id", connection.organization_id.as_str())],
        )
        .await;
        Ok(SamlStart {
            authorization_url,
            relay_state: state,
            request_id: authn_request.id,
        })
    }

    /// Complete an HTTP-POST SAML response for a connection.
    ///
    /// The one-time RelayState is consumed atomically before SAML verification.
    /// The pending record must match the connection id and must not be expired.
    /// The stored connection must still be enabled and belong to the pending
    /// organization. The response is verified with samael using
    /// `ExpectedRequest::One` for the pending AuthnRequest id, so unsolicited
    /// and IdP-initiated responses are rejected.
    ///
    /// A verified assertion id is recorded atomically before account resolution
    /// and rejected if previously seen. The verified assertion must contain a
    /// nonempty `NameID` and the configured email attribute. The email is
    /// treated as verified only because a verified signature covers the
    /// assertion. Its domain must be allowed when the connection has a domain
    /// list. Accounts resolve through
    /// [`AuthService::external_login`] with provider key `saml:{connection_id}`.
    /// Auto-join requires `auto_join` and at least one allowed domain; the
    /// configured default role can never be owner, and existing membership
    /// roles are never changed.
    pub async fn complete(
        &self,
        connection_id: &str,
        saml_response: &str,
        relay_state: &str,
    ) -> SamlResult<SamlLogin> {
        if saml_response.trim().is_empty() {
            return Err(SamlError::invalid_input("SAMLResponse is required"));
        }
        if relay_state.is_empty() {
            return Err(SamlError::invalid_input("RelayState is required"));
        }
        if relay_state.len() > MAX_RELAY_STATE_LEN || relay_state.chars().any(char::is_control) {
            self.audit_login_denied(None, "invalid_or_expired_state")
                .await;
            return Err(SamlError::unauthorized(
                "SAML login state is invalid or expired",
            ));
        }
        let now = self.now();
        let state_hash = pending_state_hash(relay_state);
        let Some(pending) = self.store.consume_pending(&state_hash, now).await? else {
            self.audit_login_denied(None, "invalid_or_expired_state")
                .await;
            return Err(SamlError::unauthorized(
                "SAML login state is invalid or expired",
            ));
        };
        if pending.connection_id != connection_id || pending.expires_at <= now {
            self.audit_login_denied(None, "state_connection_mismatch")
                .await;
            return Err(SamlError::unauthorized(
                "SAML login state is invalid or expired",
            ));
        }
        if !is_valid_request_id(&pending.request_id) {
            self.audit_login_denied(None, "invalid_pending_state").await;
            return Err(SamlError::unauthorized(
                "SAML login state is invalid or expired",
            ));
        }
        let Some(record) = self.store.find_connection(&pending.connection_id).await? else {
            self.audit_login_denied(None, "connection_unavailable")
                .await;
            return Err(SamlError::unauthorized("SAML login could not be completed"));
        };
        let connection = record.connection.clone();
        if !connection.enabled || connection.organization_id != pending.organization_id {
            self.audit_login_denied(Some(&connection), "connection_unavailable")
                .await;
            return Err(SamlError::unauthorized("SAML login could not be completed"));
        }
        let now_timestamp = match timestamp_from_unix(now) {
            Ok(now) => now,
            Err(error) => {
                self.audit_login_failed(Some(&connection), "clock_unavailable")
                    .await;
                return Err(error);
            }
        };
        let service_provider = match service_provider_for(
            &record,
            self.max_clock_skew,
            self.require_assertions_signed,
        ) {
            Ok(service_provider) => service_provider,
            Err(error) => {
                self.audit_login_failed(Some(&connection), "provider_unavailable")
                    .await;
                return Err(error);
            }
        };
        let verified = match service_provider.parse_post_response_at(
            saml_response,
            ExpectedRequest::One(&pending.request_id),
            now_timestamp,
        ) {
            Ok(verified) => verified,
            Err(_) => {
                self.audit_login_denied(Some(&connection), "response_rejected")
                    .await;
                return Err(SamlError::unauthorized("SAML authentication failed"));
            }
        };
        if verified.was_encrypted()
            || (!verified.response_was_signed() && !verified.assertion_was_signed())
        {
            self.audit_login_denied(Some(&connection), "response_unsigned")
                .await;
            return Err(SamlError::unauthorized("SAML authentication failed"));
        }
        if self.require_assertions_signed && !verified.assertion_was_signed() {
            self.audit_login_denied(Some(&connection), "assertion_unsigned")
                .await;
            return Err(SamlError::unauthorized("SAML authentication failed"));
        }
        let assertion_id = verified.assertion_id();
        if assertion_id.is_empty()
            || assertion_id.len() > MAX_ASSERTION_ID_LEN
            || assertion_id
                .chars()
                .any(|character| character.is_control() || character.is_whitespace())
        {
            self.audit_login_denied(Some(&connection), "invalid_assertion")
                .await;
            return Err(SamlError::unauthorized("SAML authentication failed"));
        }
        let replay_until = unix_seconds_ceil(verified.replay_until());
        let recorded = match self
            .store
            .record_assertion(assertion_id, replay_until, now)
            .await
        {
            Ok(recorded) => recorded,
            Err(_) => {
                self.audit_login_failed(Some(&connection), "replay_store_unavailable")
                    .await;
                return Err(SamlError::internal("SAML replay protection is unavailable"));
            }
        };
        if !recorded {
            self.audit_login_denied(Some(&connection), "assertion_replayed")
                .await;
            return Err(SamlError::unauthorized(
                "SAML assertion has already been used",
            ));
        }
        let subject = verified.subject_name_id().map(str::trim).filter(|subject| {
            !subject.is_empty()
                && subject.len() <= MAX_SUBJECT_LEN
                && !subject.chars().any(char::is_control)
        });
        let Some(subject) = subject else {
            self.audit_login_denied(Some(&connection), "missing_subject")
                .await;
            return Err(SamlError::forbidden("SAML identity is incomplete"));
        };
        if let Some(expected) = connection.name_id_format.as_deref()
            && verified.subject_name_id_format() != Some(expected)
        {
            self.audit_login_denied(Some(&connection), "invalid_name_id_format")
                .await;
            return Err(SamlError::forbidden("SAML identity is incomplete"));
        }
        let email = match assertion_email(&verified, &connection.email_attribute) {
            Ok(email) => email,
            Err(reason) => {
                self.audit_login_denied(Some(&connection), reason).await;
                return Err(SamlError::forbidden(
                    "SAML assertion did not contain a usable email address",
                ));
            }
        };
        if !connection.allowed_email_domains.is_empty()
            && !connection
                .allowed_email_domains
                .iter()
                .any(|allowed| allowed == &email.domain)
        {
            self.audit_login_denied(Some(&connection), "domain_not_allowed")
                .await;
            return Err(SamlError::forbidden(
                "email domain is not allowed for this SAML connection",
            ));
        }
        let provider_key = format!("saml:{}", connection.id);
        let user = match self
            .auth
            .external_login(&provider_key, subject, Some(&email.normalized), true)
            .await
        {
            Ok(user) => user,
            Err(error) => {
                let saml_error = map_auth_error(error);
                self.audit_login_denied(Some(&connection), "account_not_allowed")
                    .await;
                return Err(saml_error);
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
                            "saml.membership.provision",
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
                    self.audit_login_failed(Some(&connection), "membership_unavailable")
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
                "saml.login.success",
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
        Ok(SamlLogin {
            user,
            connection,
            membership,
            provisioned,
        })
    }

    /// Remove replay entries expired at the current injected-clock time.
    ///
    /// Stores also purge expired entries during `record_assertion`; this method
    /// is provided for application-owned maintenance jobs.
    pub async fn cleanup_replay(&self) -> SamlResult<usize> {
        self.store.cleanup_replay(self.now()).await
    }
}

fn assertion_email(
    verified: &samael::service_provider::VerifiedAssertion,
    attribute: &str,
) -> Result<ValidEmail, &'static str> {
    let mut email: Option<ValidEmail> = None;
    for raw in verified.attribute_values(attribute) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(valid) = validate_email(trimmed) else {
            return Err("invalid_email");
        };
        match &email {
            Some(existing) if existing.normalized != valid.normalized => {
                return Err("ambiguous_email");
            }
            Some(_) => {}
            None => email = Some(valid),
        }
    }
    email.ok_or("missing_email")
}

fn map_org_error(error: OrgError) -> SamlError {
    match error.status() {
        StatusCode::FORBIDDEN => SamlError::forbidden(error.detail().to_owned()),
        StatusCode::NOT_FOUND => SamlError::not_found(error.detail().to_owned()),
        StatusCode::CONFLICT => SamlError::conflict(error.detail().to_owned()),
        StatusCode::BAD_REQUEST => SamlError::invalid_input(error.detail().to_owned()),
        _ => SamlError::internal("organization operation failed"),
    }
}

fn map_auth_error(error: AuthError) -> SamlError {
    match error.status() {
        StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED | StatusCode::BAD_REQUEST => {
            SamlError::forbidden("SAML account is not allowed")
        }
        _ => SamlError::internal("SAML account provisioning failed"),
    }
}
