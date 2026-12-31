//! SCIM token management, user/group provisioning, filtering, and role
//! reconciliation.

use std::sync::Arc;

use keldstone::http::StatusCode;
#[cfg(feature = "audit")]
use keldstone_audit::{AuditActor, AuditEvent, AuditLog, AuditOutcome, AuditSink};
use keldstone_auth_session::{AuthError, AuthService, AuthStore};
use keldstone_clock::{Clock, SystemClock};
use keldstone_orgs::{Membership, OrgError, OrgService, OrgStore, Role};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::error::{ScimError, ScimResult};
use crate::model::{
    NewScimToken, ScimConfig, ScimGroup, ScimGroupInput, ScimGroupPatch, ScimList, ScimName,
    ScimPrincipal, ScimProvisioningRole, ScimToken, ScimTokenRecord, ScimUser, ScimUserInput,
    ScimUserPatch,
};
use crate::store::ScimStore;

/// Prefix for raw SCIM bearer tokens.
pub const SCIM_TOKEN_PREFIX: &str = "rscim_";

/// SCIM service built on application-owned auth, organization, and SCIM stores.
///
/// `B`, `O`, and `S` are the application's auth, organization, and SCIM stores.
/// The service creates passwordless accounts in `B`, provisions memberships
/// through [`OrgService::provision_membership`], and applies its group role
/// mapping only to non-owner memberships.
pub struct ScimService<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
{
    store: Arc<S>,
    auth: Arc<AuthService<B>>,
    organizations: Arc<OrgService<O>>,
    clock: Arc<dyn Clock>,
    config: ScimConfig,
    #[cfg(feature = "audit")]
    audit: Option<AuditLog>,
}

impl<B, O, S> Clone for ScimService<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
{
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            auth: Arc::clone(&self.auth),
            organizations: Arc::clone(&self.organizations),
            clock: Arc::clone(&self.clock),
            config: self.config.clone(),
            #[cfg(feature = "audit")]
            audit: self.audit.clone(),
        }
    }
}

impl<B, O, S> ScimService<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
{
    /// Create a service with the system clock and default configuration.
    pub fn new(store: S, auth: Arc<AuthService<B>>, organizations: Arc<OrgService<O>>) -> Self {
        Self {
            store: Arc::new(store),
            auth,
            organizations,
            clock: Arc::new(SystemClock::new()),
            config: ScimConfig::default(),
            #[cfg(feature = "audit")]
            audit: None,
        }
    }

    /// Replace the clock used for all SCIM timestamps.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Replace the SCIM configuration.
    pub fn with_config(mut self, config: ScimConfig) -> Self {
        self.config = config;
        self
    }

    /// Add safe SCIM audit events.
    ///
    /// Events use stable actions (`scim.user.create`, `scim.group.update`,
    /// `scim.token.issue`, `scim.membership.role_change`, and similar), server
    /// side ids, and role names. They never include raw tokens, secret hashes,
    /// email addresses, userNames, display names, or request bodies. SCIM
    /// provisioning actions are attributed to the SCIM token id as an API-key
    /// audit actor; token administration is attributed to the admin user.
    #[cfg(feature = "audit")]
    pub fn with_audit(mut self, sink: impl AuditSink + 'static) -> Self {
        self.audit = Some(AuditLog::new(sink));
        self
    }

    /// Borrow the SCIM store.
    pub fn store(&self) -> &Arc<S> {
        &self.store
    }

    /// Borrow the auth service used for account provisioning.
    pub fn auth(&self) -> &Arc<AuthService<B>> {
        &self.auth
    }

    /// Borrow the organization service used for authorization and membership
    /// provisioning.
    pub fn organizations(&self) -> &Arc<OrgService<O>> {
        &self.organizations
    }

    /// The effective SCIM configuration.
    pub fn config(&self) -> &ScimConfig {
        &self.config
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

    // ---------------------------------------------------------------------
    // Token administration
    // ---------------------------------------------------------------------

    async fn require_organization_admin(
        &self,
        actor_id: &str,
        organization_id: &str,
    ) -> ScimResult<Membership> {
        if actor_id.trim().is_empty() {
            return Err(ScimError::unauthorized("authentication required"));
        }
        let membership = match self
            .organizations
            .membership(actor_id, organization_id)
            .await
        {
            Ok(membership) => membership,
            Err(error) if error.status() == StatusCode::NOT_FOUND => {
                return Err(ScimError::forbidden(
                    "organization owner or admin access is required",
                ));
            }
            Err(error) => return Err(map_org_error(error)),
        };
        if !membership.role.at_least(Role::Admin) {
            return Err(ScimError::forbidden(
                "organization owner or admin access is required",
            ));
        }
        Ok(membership)
    }

    /// Issue a SCIM bearer token for one organization.
    ///
    /// The actor must be an owner or admin of the organization. Only the token
    /// digest is stored; the raw token is returned once.
    pub async fn issue_token(
        &self,
        actor_id: &str,
        organization_id: &str,
        name: &str,
    ) -> ScimResult<NewScimToken> {
        let _actor = self
            .require_organization_admin(actor_id, organization_id)
            .await?;
        let name = validate_token_name(name)?;
        let id = Uuid::new_v4().simple().to_string();
        let secret = new_token_secret();
        let raw_token = format!("{SCIM_TOKEN_PREFIX}{id}.{secret}");
        let now = self.now();
        let record = ScimTokenRecord {
            token: ScimToken {
                id: id.clone(),
                organization_id: organization_id.to_owned(),
                name,
                created_by: actor_id.to_owned(),
                created_at: now,
                rotated_at: None,
                revoked_at: None,
            },
            secret_hash: hash_token_secret(&secret),
        };
        let token = record.token.clone();
        self.store.create_token(record).await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::User(actor_id.to_owned()),
            "scim.token.issue",
            AuditOutcome::Success,
            Some(&id),
            &[
                ("organization_id", organization_id),
                ("actor_role", _actor.role.as_str()),
            ],
        )
        .await;
        Ok(NewScimToken { token, raw_token })
    }

    /// List token metadata for one organization. Owners and admins only.
    pub async fn list_tokens(
        &self,
        actor_id: &str,
        organization_id: &str,
    ) -> ScimResult<Vec<ScimToken>> {
        let _ = self
            .require_organization_admin(actor_id, organization_id)
            .await?;
        self.store.list_tokens(organization_id).await
    }

    /// Revoke a SCIM token. Revocation is idempotent.
    ///
    /// The token must belong to the organization. Owners and admins only.
    pub async fn revoke_token(
        &self,
        actor_id: &str,
        organization_id: &str,
        token_id: &str,
    ) -> ScimResult<()> {
        let _actor = self
            .require_organization_admin(actor_id, organization_id)
            .await?;
        let now = self.now();
        let existed = self
            .store
            .revoke_token(organization_id, token_id, now)
            .await?;
        if !existed {
            return Err(ScimError::not_found("SCIM token not found"));
        }
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::User(actor_id.to_owned()),
            "scim.token.revoke",
            AuditOutcome::Success,
            Some(token_id),
            &[("organization_id", organization_id)],
        )
        .await;
        Ok(())
    }

    /// Rotate an active token's secret. Owners and admins only.
    ///
    /// The token id stays stable, the previous secret stops working
    /// immediately, and the new raw token is returned once.
    pub async fn rotate_token(
        &self,
        actor_id: &str,
        organization_id: &str,
        token_id: &str,
    ) -> ScimResult<NewScimToken> {
        let _ = self
            .require_organization_admin(actor_id, organization_id)
            .await?;
        let Some(existing) = self.store.find_token(token_id).await? else {
            return Err(ScimError::not_found("SCIM token not found"));
        };
        if existing.token.organization_id != organization_id {
            return Err(ScimError::not_found("SCIM token not found"));
        }
        if existing.token.revoked_at.is_some() {
            return Err(ScimError::conflict("SCIM token is revoked"));
        }
        let secret = new_token_secret();
        let raw_token = format!("{SCIM_TOKEN_PREFIX}{token_id}.{secret}");
        let now = self.now();
        let token = self
            .store
            .rotate_token(organization_id, token_id, &hash_token_secret(&secret), now)
            .await?
            .ok_or_else(|| ScimError::conflict("SCIM token is revoked"))?;
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::User(actor_id.to_owned()),
            "scim.token.rotate",
            AuditOutcome::Success,
            Some(token_id),
            &[("organization_id", organization_id)],
        )
        .await;
        Ok(NewScimToken { token, raw_token })
    }

    /// Authenticate a raw SCIM bearer token.
    ///
    /// Token secrets are compared in constant time against the stored digest.
    /// Invalid and revoked tokens give the same error.
    pub async fn authenticate(&self, raw_token: &str) -> ScimResult<ScimPrincipal> {
        let Some((token_id, secret)) = parse_raw_token(raw_token) else {
            self.audit_auth_denied().await;
            return Err(ScimError::unauthorized("invalid SCIM bearer token"));
        };
        let record = match self.store.find_token(token_id).await {
            Ok(record) => record,
            Err(error) => {
                self.audit_auth_failure().await;
                return Err(error);
            }
        };
        let Some(record) = record else {
            self.audit_auth_denied().await;
            return Err(ScimError::unauthorized("invalid SCIM bearer token"));
        };
        let expected = record.secret_hash.as_bytes();
        let actual = hash_token_secret(secret);
        let actual = actual.as_bytes();
        let matches = expected.len() == actual.len() && bool::from(expected.ct_eq(actual));
        if !matches || record.token.revoked_at.is_some() {
            self.audit_auth_denied().await;
            return Err(ScimError::unauthorized("invalid SCIM bearer token"));
        }
        Ok(ScimPrincipal {
            token_id: record.token.id,
            organization_id: record.token.organization_id,
            name: record.token.name,
        })
    }

    #[cfg(feature = "audit")]
    async fn audit_auth_denied(&self) {
        self.record_audit(
            AuditActor::Anonymous,
            "scim.auth",
            AuditOutcome::Denied,
            None,
            &[],
        )
        .await;
    }

    #[cfg(feature = "audit")]
    async fn audit_auth_failure(&self) {
        self.record_audit(
            AuditActor::Anonymous,
            "scim.auth",
            AuditOutcome::Failure,
            None,
            &[],
        )
        .await;
    }

    #[cfg(not(feature = "audit"))]
    async fn audit_auth_denied(&self) {}

    #[cfg(not(feature = "audit"))]
    async fn audit_auth_failure(&self) {}

    // ---------------------------------------------------------------------
    // Users
    // ---------------------------------------------------------------------

    /// Provision a SCIM user in the principal's organization.
    ///
    /// The auth account is created without a password when it does not exist.
    /// SCIM never accepts, sets, or clears a password. Active users receive
    /// the configured default role, if any, subject to the owner protection in
    /// role reconciliation.
    ///
    /// The application's other auth-session flows (password recovery and magic
    /// links) remain governed by the application's auth configuration; SCIM
    /// does not add an account-disable flag to auth-session. See the crate
    /// README for the exact `active` and deprovisioning behavior.
    pub async fn create_user(
        &self,
        principal: &ScimPrincipal,
        input: ScimUserInput,
    ) -> ScimResult<ScimUser> {
        let organization_id = &principal.organization_id;
        let validated = validate_user_input(input, None)?;

        if self
            .store
            .find_user_by_user_name(organization_id, &validated.user_name)
            .await?
            .is_some()
        {
            return Err(ScimError::uniqueness("userName already exists"));
        }
        if let Some(external_id) = validated.external_id.as_deref()
            && self
                .store
                .find_user_by_external_id(organization_id, external_id)
                .await?
                .is_some()
        {
            return Err(ScimError::uniqueness("externalId already exists"));
        }
        if self
            .store
            .find_user_by_email(organization_id, &validated.email)
            .await?
            .is_some()
        {
            return Err(ScimError::uniqueness(
                "a user with this email already exists in this organization",
            ));
        }

        let auth_user = match self
            .auth
            .store()
            .find_by_email(&validated.email)
            .await
            .map_err(map_auth_error)?
        {
            Some(user) => {
                if self
                    .store
                    .find_user_by_auth_id(organization_id, &user.id)
                    .await?
                    .is_some()
                {
                    return Err(ScimError::uniqueness(
                        "a user with this email already exists in this organization",
                    ));
                }
                if self.config.verifies_emails() && !user.email_verified {
                    self.auth
                        .store()
                        .mark_email_verified(&user.id)
                        .await
                        .map_err(map_auth_error)?;
                }
                user
            }
            None => {
                let user = self
                    .auth
                    .store()
                    .create_user(&validated.email, None)
                    .await
                    .map_err(map_auth_error)?;
                if self.config.verifies_emails() {
                    self.auth
                        .store()
                        .mark_email_verified(&user.id)
                        .await
                        .map_err(map_auth_error)?;
                }
                user
            }
        };

        let now = self.now();
        let mut user = ScimUser {
            id: Uuid::new_v4().to_string(),
            organization_id: organization_id.to_owned(),
            auth_user_id: auth_user.id,
            user_name: validated.user_name,
            email: validated.email,
            external_id: validated.external_id,
            display_name: validated.display_name,
            formatted_name: validated.formatted_name,
            given_name: validated.given_name,
            family_name: validated.family_name,
            active: validated.active,
            managed_role: None,
            created_at: now,
            updated_at: now,
        };
        self.store.create_user(user.clone()).await?;

        if user.active {
            if let Some(role) = self.config.default_role() {
                let (membership, created) = self
                    .organizations
                    .provision_membership(organization_id, &user.auth_user_id, role.as_role())
                    .await
                    .map_err(map_org_error)?;
                if created {
                    user.managed_role = Some(role);
                    user.updated_at = now;
                    self.store.update_user(user.clone()).await?;
                    #[cfg(not(feature = "audit"))]
                    let _ = membership.role;
                    #[cfg(feature = "audit")]
                    self.record_audit(
                        AuditActor::ApiKey(principal.token_id.clone()),
                        "scim.membership.provision",
                        AuditOutcome::Success,
                        Some(&user.auth_user_id),
                        &[
                            ("organization_id", organization_id),
                            ("role", membership.role.as_str()),
                            ("scim_user_id", user.id.as_str()),
                        ],
                    )
                    .await;
                }
            }
        } else {
            self.deactivate_user_effects(principal, &user, "inactive_on_create")
                .await?;
        }

        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::ApiKey(principal.token_id.clone()),
            "scim.user.create",
            AuditOutcome::Success,
            Some(&user.id),
            &[
                ("organization_id", organization_id),
                ("active", if user.active { "true" } else { "false" }),
            ],
        )
        .await;
        Ok(user)
    }

    /// Fetch one SCIM user in the principal's organization.
    pub async fn get_user(&self, principal: &ScimPrincipal, user_id: &str) -> ScimResult<ScimUser> {
        self.store
            .find_user(&principal.organization_id, user_id)
            .await?
            .ok_or_else(|| ScimError::not_found("SCIM user not found"))
    }

    /// List users with an optional basic filter and SCIM pagination.
    pub async fn list_users(
        &self,
        principal: &ScimPrincipal,
        filter: Option<&str>,
        start_index: usize,
        count: Option<usize>,
    ) -> ScimResult<ScimList<ScimUser>> {
        if start_index == 0 {
            return Err(ScimError::invalid_value(
                "startIndex must be a positive integer",
            ));
        }
        let filter = filter.map(parse_user_filter).transpose()?;
        let mut users = self.store.list_users(&principal.organization_id).await?;
        if let Some(filter) = filter {
            users.retain(|user| match &filter {
                UserFilter::UserName(value) => user.user_name.eq_ignore_ascii_case(value),
                UserFilter::ExternalId(value) => {
                    user.external_id.as_deref() == Some(value.as_str())
                }
                UserFilter::Id(value) => user.id == *value,
            });
        }
        paginate(users, start_index, count, self.config.max_results())
    }

    /// Replace a SCIM user.
    ///
    /// The email address of the underlying auth account cannot be changed by
    /// SCIM. UserName, names, displayName, externalId, and active can change.
    pub async fn replace_user(
        &self,
        principal: &ScimPrincipal,
        user_id: &str,
        input: ScimUserInput,
    ) -> ScimResult<ScimUser> {
        let existing = self.get_user(principal, user_id).await?;
        self.update_user(principal, existing, input, "scim.user.replace")
            .await
    }

    /// Apply supported PATCH operations to a SCIM user.
    ///
    /// Unsupported paths are rejected by the router with a SCIM `invalidPath`
    /// error. This method applies the already-validated operations in order.
    pub async fn patch_user(
        &self,
        principal: &ScimPrincipal,
        user_id: &str,
        operations: &[ScimUserPatch],
    ) -> ScimResult<ScimUser> {
        let existing = self.get_user(principal, user_id).await?;
        let mut input = ScimUserInput {
            user_name: existing.user_name.clone(),
            email: Some(existing.email.clone()),
            external_id: existing.external_id.clone(),
            display_name: existing.display_name.clone(),
            name: ScimName {
                formatted: existing.formatted_name.clone(),
                given_name: existing.given_name.clone(),
                family_name: existing.family_name.clone(),
            },
            active: existing.active,
        };
        for operation in operations {
            match operation {
                ScimUserPatch::SetActive(active) => input.active = *active,
                ScimUserPatch::SetUserName(user_name) => input.user_name = user_name.clone(),
                ScimUserPatch::SetExternalId(external_id) => {
                    input.external_id = external_id.clone();
                }
                ScimUserPatch::SetDisplayName(display_name) => {
                    input.display_name = display_name.clone();
                }
                ScimUserPatch::SetName(name) => input.name = name.clone(),
                ScimUserPatch::SetFormattedName(formatted) => {
                    input.name.formatted = formatted.clone();
                }
                ScimUserPatch::SetGivenName(given_name) => {
                    input.name.given_name = given_name.clone();
                }
                ScimUserPatch::SetFamilyName(family_name) => {
                    input.name.family_name = family_name.clone();
                }
            }
        }
        self.update_user(principal, existing, input, "scim.user.patch")
            .await
    }

    async fn update_user(
        &self,
        principal: &ScimPrincipal,
        existing: ScimUser,
        input: ScimUserInput,
        action: &str,
    ) -> ScimResult<ScimUser> {
        #[cfg(not(feature = "audit"))]
        let _ = action;
        let organization_id = &principal.organization_id;
        let validated = validate_user_input(input, Some(&existing.email))?;

        if let Some(other) = self
            .store
            .find_user_by_user_name(organization_id, &validated.user_name)
            .await?
            && other.id != existing.id
        {
            return Err(ScimError::uniqueness("userName already exists"));
        }
        if let Some(external_id) = validated.external_id.as_deref()
            && let Some(other) = self
                .store
                .find_user_by_external_id(organization_id, external_id)
                .await?
            && other.id != existing.id
        {
            return Err(ScimError::uniqueness("externalId already exists"));
        }
        if let Some(other) = self
            .store
            .find_user_by_email(organization_id, &validated.email)
            .await?
            && other.id != existing.id
        {
            return Err(ScimError::uniqueness(
                "a user with this email already exists in this organization",
            ));
        }

        let was_active = existing.active;
        let mut updated = ScimUser {
            user_name: validated.user_name,
            email: validated.email,
            external_id: validated.external_id,
            display_name: validated.display_name,
            formatted_name: validated.formatted_name,
            given_name: validated.given_name,
            family_name: validated.family_name,
            active: validated.active,
            managed_role: if validated.active {
                existing.managed_role
            } else {
                None
            },
            updated_at: self.now(),
            ..existing
        };
        self.store.update_user(updated.clone()).await?;

        if was_active && !updated.active {
            self.deactivate_user_effects(principal, &updated, "active_false")
                .await?;
        } else if !was_active && updated.active {
            self.reconcile_users(principal, &[updated.id.clone()])
                .await?;
            if let Some(reloaded) = self.store.find_user(organization_id, &updated.id).await? {
                updated = reloaded;
            }
        }

        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::ApiKey(principal.token_id.clone()),
            action,
            AuditOutcome::Success,
            Some(&updated.id),
            &[
                ("organization_id", organization_id),
                ("active", if updated.active { "true" } else { "false" }),
            ],
        )
        .await;
        Ok(updated)
    }

    /// Delete a SCIM user mapping and remove the user's organization access.
    ///
    /// SCIM never deprovisions an organization owner. A non-owner membership
    /// is removed after session revocation, the SCIM mapping is deleted, and
    /// the user is removed from all SCIM groups. The global auth account is
    /// intentionally retained because it may be shared by other organizations
    /// and SCIM auth stores expose no account deletion API.
    pub async fn delete_user(&self, principal: &ScimPrincipal, user_id: &str) -> ScimResult<()> {
        let organization_id = &principal.organization_id;
        let user = self.get_user(principal, user_id).await?;
        let organization_store = self.organizations.store();
        let membership = organization_store
            .find_membership(organization_id, &user.auth_user_id)
            .await
            .map_err(map_org_error)?;
        if membership
            .as_ref()
            .is_some_and(|membership| membership.role == Role::Owner)
        {
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::ApiKey(principal.token_id.clone()),
                "scim.user.delete",
                AuditOutcome::Denied,
                Some(&user.id),
                &[
                    ("organization_id", organization_id.as_str()),
                    ("reason", "owner_protected"),
                ],
            )
            .await;
            return Err(ScimError::conflict(
                "organization owners cannot be deprovisioned through SCIM",
            ));
        }

        self.auth
            .revoke_all_sessions(&user.auth_user_id)
            .await
            .map_err(map_auth_error)?;

        if let Some(membership) = membership {
            organization_store
                .remove_membership(organization_id, &user.auth_user_id)
                .await
                .map_err(map_org_error)?;
            let _ = organization_store
                .clear_active_organization(&user.auth_user_id, organization_id)
                .await;
            #[cfg(not(feature = "audit"))]
            let _ = membership.role;
            #[cfg(feature = "audit")]
            self.record_audit(
                AuditActor::ApiKey(principal.token_id.clone()),
                "scim.membership.remove",
                AuditOutcome::Success,
                Some(&user.auth_user_id),
                &[
                    ("organization_id", organization_id.as_str()),
                    ("role", membership.role.as_str()),
                    ("reason", "user_delete"),
                ],
            )
            .await;
        }

        let now = self.now();
        for mut group in self.store.list_groups(organization_id).await? {
            if group.members.iter().any(|member| member == &user.id) {
                group.members.retain(|member| member != &user.id);
                group.updated_at = now;
                self.store.update_group(group).await?;
            }
        }

        if !self.store.delete_user(organization_id, user_id).await? {
            return Err(ScimError::not_found("SCIM user not found"));
        }
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::ApiKey(principal.token_id.clone()),
            "scim.user.delete",
            AuditOutcome::Success,
            Some(&user.id),
            &[("organization_id", organization_id.as_str())],
        )
        .await;
        Ok(())
    }

    async fn deactivate_user_effects(
        &self,
        principal: &ScimPrincipal,
        user: &ScimUser,
        reason: &str,
    ) -> ScimResult<()> {
        #[cfg(not(feature = "audit"))]
        let _ = (principal, reason);
        self.auth
            .revoke_all_sessions(&user.auth_user_id)
            .await
            .map_err(map_auth_error)?;
        let organization_store = self.organizations.store();
        let Some(membership) = organization_store
            .find_membership(&user.organization_id, &user.auth_user_id)
            .await
            .map_err(map_org_error)?
        else {
            return Ok(());
        };
        if membership.role == Role::Owner {
            // The owner membership is deliberately preserved. SCIM never
            // modifies owner memberships, so the last-owner invariant and
            // owner authority cannot be bypassed by deactivation.
            return Ok(());
        }
        organization_store
            .remove_membership(&user.organization_id, &user.auth_user_id)
            .await
            .map_err(map_org_error)?;
        let _ = organization_store
            .clear_active_organization(&user.auth_user_id, &user.organization_id)
            .await;
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::ApiKey(principal.token_id.clone()),
            "scim.membership.remove",
            AuditOutcome::Success,
            Some(&user.auth_user_id),
            &[
                ("organization_id", user.organization_id.as_str()),
                ("role", membership.role.as_str()),
                ("reason", reason),
            ],
        )
        .await;
        Ok(())
    }

    // ---------------------------------------------------------------------
    // Groups
    // ---------------------------------------------------------------------

    /// Provision a SCIM group in the principal's organization.
    ///
    /// Members must be existing SCIM users in the same organization. If the
    /// group matches the configured role mapping, member organization roles
    /// are reconciled safely.
    pub async fn create_group(
        &self,
        principal: &ScimPrincipal,
        input: ScimGroupInput,
    ) -> ScimResult<ScimGroup> {
        let organization_id = &principal.organization_id;
        let input = self.validate_group_input(principal, input).await?;
        let now = self.now();
        let group = ScimGroup {
            id: Uuid::new_v4().to_string(),
            organization_id: organization_id.to_owned(),
            display_name: input.display_name,
            external_id: input.external_id,
            members: input.members,
            created_at: now,
            updated_at: now,
        };
        self.store.create_group(group.clone()).await?;
        if self
            .config
            .role_mapping()
            .role_for(&group.id, &group.display_name)
            .is_some()
        {
            self.reconcile_users(principal, &group.members).await?;
        }
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::ApiKey(principal.token_id.clone()),
            "scim.group.create",
            AuditOutcome::Success,
            Some(&group.id),
            &[("organization_id", organization_id.as_str())],
        )
        .await;
        Ok(group)
    }

    /// Fetch one SCIM group in the principal's organization.
    pub async fn get_group(
        &self,
        principal: &ScimPrincipal,
        group_id: &str,
    ) -> ScimResult<ScimGroup> {
        self.store
            .find_group(&principal.organization_id, group_id)
            .await?
            .ok_or_else(|| ScimError::not_found("SCIM group not found"))
    }

    /// List groups with an optional basic filter and SCIM pagination.
    pub async fn list_groups(
        &self,
        principal: &ScimPrincipal,
        filter: Option<&str>,
        start_index: usize,
        count: Option<usize>,
    ) -> ScimResult<ScimList<ScimGroup>> {
        if start_index == 0 {
            return Err(ScimError::invalid_value(
                "startIndex must be a positive integer",
            ));
        }
        let filter = filter.map(parse_group_filter).transpose()?;
        let mut groups = self.store.list_groups(&principal.organization_id).await?;
        if let Some(filter) = filter {
            groups.retain(|group| match &filter {
                GroupFilter::DisplayName(value) => group.display_name.eq_ignore_ascii_case(value),
                GroupFilter::ExternalId(value) => {
                    group.external_id.as_deref() == Some(value.as_str())
                }
                GroupFilter::Id(value) => group.id == *value,
                GroupFilter::Member(value) => group.members.iter().any(|member| member == value),
            });
        }
        paginate(groups, start_index, count, self.config.max_results())
    }

    /// Replace a SCIM group and its member set.
    pub async fn replace_group(
        &self,
        principal: &ScimPrincipal,
        group_id: &str,
        input: ScimGroupInput,
    ) -> ScimResult<ScimGroup> {
        self.update_group(principal, group_id, input, "scim.group.replace")
            .await
    }

    async fn update_group(
        &self,
        principal: &ScimPrincipal,
        group_id: &str,
        input: ScimGroupInput,
        action: &str,
    ) -> ScimResult<ScimGroup> {
        #[cfg(not(feature = "audit"))]
        let _ = action;
        let existing = self.get_group(principal, group_id).await?;
        let input = self.validate_group_input(principal, input).await?;
        let mut updated = ScimGroup {
            id: existing.id.clone(),
            organization_id: existing.organization_id.clone(),
            display_name: input.display_name,
            external_id: input.external_id,
            members: input.members,
            created_at: existing.created_at,
            updated_at: self.now(),
        };
        self.store.update_group(updated.clone()).await?;
        let affected = affected_members(&updated, &existing);
        self.reconcile_users(principal, &affected).await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::ApiKey(principal.token_id.clone()),
            action,
            AuditOutcome::Success,
            Some(&updated.id),
            &[("organization_id", updated.organization_id.as_str())],
        )
        .await;
        if let Some(reloaded) = self
            .store
            .find_group(&principal.organization_id, group_id)
            .await?
        {
            updated = reloaded;
        }
        Ok(updated)
    }

    /// Apply supported PATCH operations to a SCIM group.
    pub async fn patch_group(
        &self,
        principal: &ScimPrincipal,
        group_id: &str,
        operations: &[ScimGroupPatch],
    ) -> ScimResult<ScimGroup> {
        let existing = self.get_group(principal, group_id).await?;
        let mut input = ScimGroupInput {
            display_name: existing.display_name.clone(),
            external_id: existing.external_id.clone(),
            members: existing.members.clone(),
        };
        for operation in operations {
            match operation {
                ScimGroupPatch::SetDisplayName(display_name) => {
                    input.display_name = display_name.clone();
                }
                ScimGroupPatch::SetExternalId(external_id) => {
                    input.external_id = external_id.clone();
                }
                ScimGroupPatch::AddMembers(members) => {
                    input.members.extend(members.iter().cloned());
                }
                ScimGroupPatch::RemoveMembers(members) => {
                    input.members.retain(|member| !members.contains(member));
                }
                ScimGroupPatch::ReplaceMembers(members) => {
                    input.members = members.clone();
                }
            }
        }
        self.update_group(principal, group_id, input, "scim.group.patch")
            .await
    }

    /// Delete a SCIM group and reconcile the organization roles of its former
    /// members.
    pub async fn delete_group(&self, principal: &ScimPrincipal, group_id: &str) -> ScimResult<()> {
        let group = self.get_group(principal, group_id).await?;
        if !self
            .store
            .delete_group(&principal.organization_id, group_id)
            .await?
        {
            return Err(ScimError::not_found("SCIM group not found"));
        }
        self.reconcile_users(principal, &group.members).await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            AuditActor::ApiKey(principal.token_id.clone()),
            "scim.group.delete",
            AuditOutcome::Success,
            Some(&group.id),
            &[("organization_id", group.organization_id.as_str())],
        )
        .await;
        Ok(())
    }

    async fn validate_group_input(
        &self,
        principal: &ScimPrincipal,
        input: ScimGroupInput,
    ) -> ScimResult<ScimGroupInput> {
        let display_name = validate_plain(
            &input.display_name,
            "group displayName must be 1-256 printable characters",
            256,
        )?;
        let external_id = validate_optional_plain(
            input.external_id,
            "group externalId must be at most 255 printable characters",
            255,
        )?;
        let mut members = input.members;
        for member in &members {
            if member.trim().is_empty() {
                return Err(ScimError::invalid_value("group member value is required"));
            }
        }
        members.sort();
        members.dedup();
        for member in &members {
            if self
                .store
                .find_user(&principal.organization_id, member)
                .await?
                .is_none()
            {
                return Err(ScimError::invalid_value(
                    "group member does not exist in this organization",
                ));
            }
        }
        Ok(ScimGroupInput {
            display_name,
            external_id,
            members,
        })
    }

    // ---------------------------------------------------------------------
    // Role reconciliation
    // ---------------------------------------------------------------------

    async fn reconcile_users(
        &self,
        principal: &ScimPrincipal,
        user_ids: &[String],
    ) -> ScimResult<()> {
        if user_ids.is_empty() {
            return Ok(());
        }
        let groups = self.store.list_groups(&principal.organization_id).await?;
        let mut seen = std::collections::BTreeSet::new();
        for user_id in user_ids {
            if !seen.insert(user_id.as_str()) {
                continue;
            }
            let Some(user) = self
                .store
                .find_user(&principal.organization_id, user_id)
                .await?
            else {
                continue;
            };
            if !user.active {
                continue;
            }
            let mut desired: Option<ScimProvisioningRole> = None;
            for group in &groups {
                if !group.members.iter().any(|member| member == &user.id) {
                    continue;
                }
                let Some(role) = self
                    .config
                    .role_mapping()
                    .role_for(&group.id, &group.display_name)
                else {
                    continue;
                };
                desired = Some(match desired {
                    Some(current) if current.rank() >= role.rank() => current,
                    _ => role,
                });
            }
            let desired = desired.or(self.config.default_role());
            self.apply_user_role(principal, user, desired).await?;
        }
        Ok(())
    }

    async fn apply_user_role(
        &self,
        principal: &ScimPrincipal,
        mut user: ScimUser,
        desired: Option<ScimProvisioningRole>,
    ) -> ScimResult<()> {
        #[cfg(not(feature = "audit"))]
        let _ = principal;
        let auth_user_id = user.auth_user_id.clone();
        let scim_user_id = user.id.clone();
        #[cfg(not(feature = "audit"))]
        let _ = (&auth_user_id, &scim_user_id);
        let organization_id = user.organization_id.clone();
        let now = self.now();
        let organization_store = self.organizations.store();
        let membership = organization_store
            .find_membership(&organization_id, &user.auth_user_id)
            .await
            .map_err(map_org_error)?;

        match membership {
            Some(membership) if membership.role == Role::Owner => {
                if user.managed_role.is_some() {
                    user.managed_role = None;
                    user.updated_at = now;
                    self.store.update_user(user).await?;
                }
                Ok(())
            }
            Some(membership) => match desired {
                Some(desired_role) => {
                    let role = desired_role.as_role();
                    match user.managed_role {
                        Some(managed) if membership.role == managed.as_role() => {
                            if membership.role != role {
                                organization_store
                                    .update_membership_role(
                                        &organization_id,
                                        &user.auth_user_id,
                                        role,
                                        now,
                                    )
                                    .await
                                    .map_err(map_org_error)?;
                                #[cfg(feature = "audit")]
                                self.record_audit(
                                    AuditActor::ApiKey(principal.token_id.clone()),
                                    "scim.membership.role_change",
                                    AuditOutcome::Success,
                                    Some(&auth_user_id),
                                    &[
                                        ("organization_id", organization_id.as_str()),
                                        ("from_role", membership.role.as_str()),
                                        ("to_role", role.as_str()),
                                        ("scim_user_id", scim_user_id.as_str()),
                                    ],
                                )
                                .await;
                            }
                            if user.managed_role != Some(desired_role) {
                                user.managed_role = Some(desired_role);
                                user.updated_at = now;
                                self.store.update_user(user).await?;
                            }
                        }
                        Some(_) => {
                            // The membership role was changed outside SCIM.
                            // Stop managing it rather than overwrite the
                            // organization's decision.
                            user.managed_role = None;
                            user.updated_at = now;
                            self.store.update_user(user).await?;
                        }
                        None => {
                            if membership.role.rank() < role.rank() {
                                organization_store
                                    .update_membership_role(
                                        &organization_id,
                                        &user.auth_user_id,
                                        role,
                                        now,
                                    )
                                    .await
                                    .map_err(map_org_error)?;
                                user.managed_role = Some(desired_role);
                                user.updated_at = now;
                                self.store.update_user(user).await?;
                                #[cfg(feature = "audit")]
                                self.record_audit(
                                    AuditActor::ApiKey(principal.token_id.clone()),
                                    "scim.membership.role_change",
                                    AuditOutcome::Success,
                                    Some(&auth_user_id),
                                    &[
                                        ("organization_id", organization_id.as_str()),
                                        ("from_role", membership.role.as_str()),
                                        ("to_role", role.as_str()),
                                        ("scim_user_id", scim_user_id.as_str()),
                                    ],
                                )
                                .await;
                            }
                        }
                    }
                    Ok(())
                }
                None => {
                    if let Some(managed) = user.managed_role {
                        if membership.role == managed.as_role() {
                            organization_store
                                .remove_membership(&organization_id, &user.auth_user_id)
                                .await
                                .map_err(map_org_error)?;
                            let _ = organization_store
                                .clear_active_organization(&user.auth_user_id, &organization_id)
                                .await;
                            #[cfg(feature = "audit")]
                            self.record_audit(
                                AuditActor::ApiKey(principal.token_id.clone()),
                                "scim.membership.remove",
                                AuditOutcome::Success,
                                Some(&user.auth_user_id),
                                &[
                                    ("organization_id", organization_id.as_str()),
                                    ("role", membership.role.as_str()),
                                    ("reason", "group_reconciliation"),
                                ],
                            )
                            .await;
                        }
                        user.managed_role = None;
                        user.updated_at = now;
                        self.store.update_user(user).await?;
                    }
                    Ok(())
                }
            },
            None => {
                if let Some(desired_role) = desired {
                    let role = desired_role.as_role();
                    let (membership, created) = self
                        .organizations
                        .provision_membership(&organization_id, &user.auth_user_id, role)
                        .await
                        .map_err(map_org_error)?;
                    if created {
                        user.managed_role = Some(desired_role);
                        user.updated_at = now;
                        self.store.update_user(user).await?;
                        #[cfg(not(feature = "audit"))]
                        let _ = membership.role;
                        #[cfg(feature = "audit")]
                        self.record_audit(
                            AuditActor::ApiKey(principal.token_id.clone()),
                            "scim.membership.provision",
                            AuditOutcome::Success,
                            Some(&auth_user_id),
                            &[
                                ("organization_id", organization_id.as_str()),
                                ("role", membership.role.as_str()),
                            ],
                        )
                        .await;
                    }
                }
                Ok(())
            }
        }
    }
}

fn affected_members(updated: &ScimGroup, previous: &ScimGroup) -> Vec<String> {
    let mut affected = updated.members.clone();
    affected.extend(previous.members.iter().cloned());
    affected.sort();
    affected.dedup();
    affected
}

fn map_org_error(error: OrgError) -> ScimError {
    match error.status() {
        StatusCode::BAD_REQUEST => ScimError::invalid_value(error.detail()),
        StatusCode::UNAUTHORIZED => ScimError::unauthorized(error.detail()),
        StatusCode::FORBIDDEN => ScimError::forbidden(error.detail()),
        StatusCode::NOT_FOUND => ScimError::not_found(error.detail()),
        StatusCode::CONFLICT => ScimError::conflict(error.detail()),
        _ => ScimError::internal(),
    }
}

fn map_auth_error(error: AuthError) -> ScimError {
    match error.status() {
        StatusCode::BAD_REQUEST => ScimError::invalid_value(error.detail()),
        StatusCode::CONFLICT => ScimError::uniqueness("userName already exists"),
        StatusCode::FORBIDDEN => ScimError::forbidden(error.detail()),
        _ => ScimError::internal(),
    }
}

fn validate_token_name(name: &str) -> ScimResult<String> {
    validate_plain(name, "token name must be 1-128 printable characters", 128)
}

fn validate_plain(value: &str, message: &'static str, max_chars: usize) -> ScimResult<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max_chars || value.chars().any(char::is_control)
    {
        return Err(ScimError::invalid_value(message));
    }
    Ok(value.to_owned())
}

fn validate_optional_plain(
    value: Option<String>,
    message: &'static str,
    max_chars: usize,
) -> ScimResult<Option<String>> {
    match value {
        None => Ok(None),
        Some(value) => {
            let value = value.trim();
            if value.is_empty() {
                return Ok(None);
            }
            if value.chars().count() > max_chars || value.chars().any(char::is_control) {
                return Err(ScimError::invalid_value(message));
            }
            Ok(Some(value.to_owned()))
        }
    }
}

fn normalize_email(email: &str) -> ScimResult<String> {
    let email = email.trim().to_ascii_lowercase();
    if email.is_empty()
        || email.len() > 320
        || !email.contains('@')
        || email
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(ScimError::invalid_value("email address is invalid"));
    }
    Ok(email)
}

struct ValidatedUserInput {
    user_name: String,
    email: String,
    external_id: Option<String>,
    display_name: Option<String>,
    formatted_name: Option<String>,
    given_name: Option<String>,
    family_name: Option<String>,
    active: bool,
}

fn validate_user_input(
    input: ScimUserInput,
    existing_email: Option<&str>,
) -> ScimResult<ValidatedUserInput> {
    let user_name = validate_plain(
        &input.user_name,
        "userName must be 1-320 printable characters",
        320,
    )?;
    let email = match input.email {
        Some(email) => Some(normalize_email(&email)?),
        None => {
            if user_name.contains('@') {
                Some(normalize_email(&user_name)?)
            } else {
                existing_email.map(str::to_owned)
            }
        }
    }
    .ok_or_else(|| ScimError::invalid_value("a valid email address is required"))?;
    if let Some(existing_email) = existing_email
        && !existing_email.eq_ignore_ascii_case(&email)
    {
        return Err(ScimError::invalid_value(
            "changing the auth account email is not supported by this SCIM integration",
        ));
    }
    let external_id = validate_optional_plain(
        input.external_id,
        "externalId must be at most 255 printable characters",
        255,
    )?;
    let display_name = validate_optional_plain(
        input.display_name,
        "displayName must be at most 256 printable characters",
        256,
    )?;
    let formatted_name = validate_optional_plain(
        input.name.formatted,
        "name.formatted must be at most 256 printable characters",
        256,
    )?;
    let given_name = validate_optional_plain(
        input.name.given_name,
        "name.givenName must be at most 256 printable characters",
        256,
    )?;
    let family_name = validate_optional_plain(
        input.name.family_name,
        "name.familyName must be at most 256 printable characters",
        256,
    )?;
    Ok(ValidatedUserInput {
        user_name,
        email,
        external_id,
        display_name,
        formatted_name,
        given_name,
        family_name,
        active: input.active,
    })
}

fn new_token_secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn hash_token_secret(secret: &str) -> String {
    let digest = Sha256::digest(secret.as_bytes());
    let mut output = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn parse_raw_token(raw_token: &str) -> Option<(&str, &str)> {
    let rest = raw_token.strip_prefix(SCIM_TOKEN_PREFIX)?;
    let (token_id, secret) = rest.split_once('.')?;
    if token_id.is_empty()
        || secret.is_empty()
        || token_id.len() > 64
        || secret.len() > 128
        || !token_id.bytes().all(|byte| byte.is_ascii_alphanumeric())
        || !secret.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return None;
    }
    Some((token_id, secret))
}

fn paginate<T>(
    mut items: Vec<T>,
    start_index: usize,
    count: Option<usize>,
    max_results: usize,
) -> ScimResult<ScimList<T>> {
    let total_results = items.len();
    let requested_count = count.unwrap_or(max_results).min(max_results);
    let resources = if start_index > total_results || requested_count == 0 {
        Vec::new()
    } else {
        let skip = start_index.saturating_sub(1);
        items.drain(..).skip(skip).take(requested_count).collect()
    };
    let items_per_page = resources.len();
    Ok(ScimList {
        total_results,
        start_index,
        items_per_page,
        resources,
    })
}

enum UserFilter {
    UserName(String),
    ExternalId(String),
    Id(String),
}

enum GroupFilter {
    DisplayName(String),
    ExternalId(String),
    Id(String),
    Member(String),
}

fn parse_user_filter(filter: &str) -> ScimResult<UserFilter> {
    let (attribute, value) = parse_equality_filter(filter)?;
    match attribute.to_ascii_lowercase().as_str() {
        "username" => Ok(UserFilter::UserName(value)),
        "externalid" => Ok(UserFilter::ExternalId(value)),
        "id" => Ok(UserFilter::Id(value)),
        _ => Err(ScimError::invalid_filter(
            "unsupported user filter attribute; use userName, externalId, or id with eq",
        )),
    }
}

fn parse_group_filter(filter: &str) -> ScimResult<GroupFilter> {
    let trimmed = filter.trim();
    if let Some((path, inner)) = trimmed.split_once('[')
        && path.eq_ignore_ascii_case("members")
        && let Some(inner) = inner.strip_suffix(']')
    {
        let (attribute, value) = parse_equality_filter(inner.trim())?;
        if !attribute.eq_ignore_ascii_case("value") {
            return Err(ScimError::invalid_filter(
                "only members[value eq \"...\"] is supported",
            ));
        }
        return Ok(GroupFilter::Member(value));
    }
    let (attribute, value) = parse_equality_filter(trimmed)?;
    match attribute.to_ascii_lowercase().as_str() {
        "displayname" => Ok(GroupFilter::DisplayName(value)),
        "externalid" => Ok(GroupFilter::ExternalId(value)),
        "id" => Ok(GroupFilter::Id(value)),
        "members.value" | "members" => Ok(GroupFilter::Member(value)),
        _ => Err(ScimError::invalid_filter(
            "unsupported group filter attribute; use displayName, externalId, id, or members.value with eq",
        )),
    }
}

pub(crate) fn parse_equality_filter(filter: &str) -> ScimResult<(String, String)> {
    let filter = filter.trim();
    if filter.is_empty() {
        return Err(ScimError::invalid_filter("filter is empty"));
    }
    let Some(attribute_end) = filter.find(char::is_whitespace) else {
        return Err(ScimError::invalid_filter(
            "filter must use the form attribute eq \"value\"",
        ));
    };
    let attribute = &filter[..attribute_end];
    if attribute.is_empty()
        || !attribute
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(ScimError::invalid_filter("filter attribute is invalid"));
    }
    let rest = filter[attribute_end..].trim_start();
    let Some(operator_end) = rest.find(char::is_whitespace) else {
        return Err(ScimError::invalid_filter(
            "filter must use the form attribute eq \"value\"",
        ));
    };
    let operator = &rest[..operator_end];
    if !operator.eq_ignore_ascii_case("eq") {
        return Err(ScimError::invalid_filter("only eq filters are supported"));
    }
    let value = rest[operator_end..].trim();
    if !value.starts_with('"') {
        return Err(ScimError::invalid_filter(
            "filter values must be quoted strings",
        ));
    }
    let value: String = serde_json::from_str(value)
        .map_err(|_| ScimError::invalid_filter("filter value is not a valid quoted string"))?;
    Ok((attribute.to_owned(), value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_secrets_hash_to_hex_digests() {
        let secret = "not-a-real-token";
        let hash = hash_token_secret(secret);
        assert_eq!(hash.len(), 64);
        assert!(hash.chars().all(|character| character.is_ascii_hexdigit()));
        assert_ne!(hash, secret);
    }

    #[test]
    fn tokens_parse_and_reject_malformed_values() {
        let raw = format!("{SCIM_TOKEN_PREFIX}abc123.def456");
        let (id, secret) = parse_raw_token(&raw).expect("parse");
        assert_eq!(id, "abc123");
        assert_eq!(secret, "def456");
        assert!(parse_raw_token("other_abc.def").is_none());
        assert!(parse_raw_token("rscim_abc").is_none());
        assert!(parse_raw_token("rscim_abc.").is_none());
        assert!(parse_raw_token("rscim_abc.def ghi").is_none());
    }

    #[test]
    fn equality_filters_parse_quoted_and_escaped_values() {
        assert!(matches!(
            parse_user_filter(r#"userName eq "Alice@Example.com""#).unwrap(),
            UserFilter::UserName(value) if value == "Alice@Example.com"
        ));
        let (attribute, value) = parse_equality_filter(r#"externalId eq "a\"b""#).unwrap();
        assert_eq!(attribute, "externalId");
        assert_eq!(value, "a\"b");
        assert!(parse_equality_filter("userName co \"x\"").is_err());
        assert!(parse_equality_filter("userName eq value").is_err());
        assert!(parse_equality_filter("").is_err());
    }
}
