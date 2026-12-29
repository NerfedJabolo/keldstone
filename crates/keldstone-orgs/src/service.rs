//! Organization lifecycle, membership, invitation, and active-organization
//! service.

use std::sync::Arc;
use std::time::Duration;

use keldstone_clock::{Clock, SystemClock};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[cfg(feature = "audit")]
use keldstone_audit::{AuditActor, AuditEvent, AuditLog, AuditOutcome, AuditSink};

use crate::error::{OrgError, OrgResult};
use crate::model::{
    ActiveOrganization, Invitation, InvitationRecord, Membership, NewInvitation, Organization,
    OwnershipTransfer, Role,
};
use crate::store::{OrgStore, OrganizationDeletionGuard};

/// Default invitation lifetime: seven days.
pub const DEFAULT_INVITATION_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const MIN_INVITATION_TTL: Duration = Duration::from_secs(1);

/// Organization operations built on an [`OrgStore`].
pub struct OrgService<B: OrgStore> {
    store: Arc<B>,
    clock: Arc<dyn Clock>,
    invitation_ttl: Duration,
    deletion_guards: Vec<Arc<dyn OrganizationDeletionGuard>>,
    #[cfg(feature = "audit")]
    audit: Option<AuditLog>,
}

impl<B: OrgStore> Clone for OrgService<B> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            clock: Arc::clone(&self.clock),
            invitation_ttl: self.invitation_ttl,
            deletion_guards: self.deletion_guards.clone(),
            #[cfg(feature = "audit")]
            audit: self.audit.clone(),
        }
    }
}

impl<B: OrgStore> OrgService<B> {
    /// Create a service using the system clock and the default invitation TTL.
    pub fn new(store: B) -> Self {
        Self {
            store: Arc::new(store),
            clock: Arc::new(SystemClock::new()),
            invitation_ttl: DEFAULT_INVITATION_TTL,
            deletion_guards: Vec::new(),
            #[cfg(feature = "audit")]
            audit: None,
        }
    }

    /// Replace the clock used for invite expiry, acceptance, and member
    /// removal.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Set the invitation lifetime. Values below one second are clamped.
    pub fn with_invitation_ttl(mut self, ttl: Duration) -> Self {
        self.invitation_ttl = ttl.max(MIN_INVITATION_TTL);
        self
    }

    /// Add a safety check consulted before an organization is deleted.
    ///
    /// Guards run after owner authorization and before [`OrgStore::delete_organization`].
    /// They are intended for application-owned state that this crate cannot
    /// clean up, especially organization-scoped `keldstone-auth-sso` connections
    /// and `keldstone-scim` tokens/users/groups. Returning an error, typically
    /// [`OrgError::conflict`], rejects the deletion; the organization and all
    /// of its rows remain unchanged. A guard must not mutate state.
    ///
    /// Without a guard, deletion removes only this crate's organization,
    /// membership, invitation, and active-organization rows. Companion-crate
    /// rows must be removed by the application before deletion.
    pub fn with_deletion_guard(mut self, guard: impl OrganizationDeletionGuard + 'static) -> Self {
        self.deletion_guards.push(Arc::new(guard));
        self
    }

    /// Add safe organization/membership/invitation audit events.
    ///
    /// Events include actor, action, target id, organization id, and role
    /// names. They never include invitation tokens, emails, or request bodies.
    #[cfg(feature = "audit")]
    pub fn with_audit(mut self, sink: impl AuditSink + 'static) -> Self {
        self.audit = Some(AuditLog::new(sink));
        self
    }

    /// Borrow the application store.
    pub fn store(&self) -> &B {
        &self.store
    }

    /// The effective invitation lifetime.
    pub fn invitation_ttl(&self) -> Duration {
        self.invitation_ttl
    }

    #[cfg(feature = "audit")]
    async fn record_audit(
        &self,
        actor_id: &str,
        action: &str,
        outcome: AuditOutcome,
        target: Option<&str>,
        metadata: &[(&str, &str)],
    ) {
        let Some(audit) = &self.audit else {
            return;
        };
        let mut event = AuditEvent::new(AuditActor::User(actor_id.to_owned()), action, outcome);
        if let Some(target) = target {
            event = event.with_target(target);
        }
        for (key, value) in metadata {
            event = event.with_metadata(*key, *value);
        }
        audit.record(event).await;
    }

    fn now(&self) -> u64 {
        self.clock.now_unix()
    }

    /// Find a user's membership in one organization.
    ///
    /// Returns a generic not-found error when the user is not a member, so
    /// callers cannot use organization ids to probe organizations.
    pub async fn membership(&self, user_id: &str, organization_id: &str) -> OrgResult<Membership> {
        self.store
            .find_membership(organization_id, user_id)
            .await?
            .ok_or_else(|| OrgError::not_found("organization not found"))
    }

    /// Find an organization the user belongs to.
    pub async fn organization(
        &self,
        user_id: &str,
        organization_id: &str,
    ) -> OrgResult<Organization> {
        self.membership(user_id, organization_id).await?;
        self.store
            .find_organization(organization_id)
            .await?
            .ok_or_else(|| OrgError::not_found("organization not found"))
    }

    /// Create an organization and make the creator its owner.
    ///
    /// Creation does not select the new organization as the creator's active
    /// organization; call [`OrgService::switch_active_organization`]
    /// explicitly.
    pub async fn create_organization(&self, owner_id: &str, name: &str) -> OrgResult<Organization> {
        let name = normalize_organization_name(name)?;
        let now = self.now();
        let organization = Organization {
            id: Uuid::new_v4().to_string(),
            name,
            created_at: now,
            updated_at: now,
        };
        let owner = Membership {
            organization_id: organization.id.clone(),
            user_id: owner_id.to_owned(),
            role: Role::Owner,
            created_at: now,
            updated_at: now,
        };
        self.store
            .create_organization(organization.clone(), owner)
            .await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            owner_id,
            "orgs.organization.create",
            AuditOutcome::Success,
            Some(&organization.id),
            &[("organization_id", organization.id.as_str())],
        )
        .await;
        Ok(organization)
    }

    /// Rename an organization. Owners and admins may rename.
    ///
    /// The name is trimmed and must be 1-128 printable characters. The
    /// organization's `updated_at` timestamp is set to the current service
    /// clock time. Returning the stored record makes repeated requests safe
    /// to retry, although each successful call refreshes `updated_at`.
    ///
    /// A caller without a membership receives the generic not-found error so
    /// organization ids cannot be probed. Members receive `forbidden`.
    pub async fn rename_organization(
        &self,
        actor_id: &str,
        organization_id: &str,
        new_name: &str,
    ) -> OrgResult<Organization> {
        let name = normalize_organization_name(new_name)?;
        let actor = self.membership(actor_id, organization_id).await?;
        if !actor.role.can_rename_organization() {
            #[cfg(feature = "audit")]
            self.record_audit(
                actor_id,
                "orgs.organization.rename",
                AuditOutcome::Denied,
                Some(organization_id),
                &[
                    ("organization_id", organization_id),
                    ("role", actor.role.as_str()),
                ],
            )
            .await;
            return Err(OrgError::forbidden(
                "only owners and admins can rename an organization",
            ));
        }
        let now = self.now();
        let organization = self
            .store
            .rename_organization(organization_id, &name, now)
            .await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            actor_id,
            "orgs.organization.rename",
            AuditOutcome::Success,
            Some(organization_id),
            &[("organization_id", organization_id)],
        )
        .await;
        Ok(organization)
    }

    /// Delete an organization and all rows owned by this crate.
    ///
    /// Only an owner may delete an organization. The store removes the
    /// organization, its memberships, its invitations, and all active
    /// organization selections for it atomically, and re-checks that the
    /// caller is still an owner at deletion time. Because the organization
    /// itself is removed, the last owner may delete it without first
    /// appointing another owner; the last-owner protection only prevents an
    /// existing organization from being left without an owner.
    ///
    /// Deletion is not idempotent: a missing or already-deleted organization
    /// returns `not_found`, and non-owners receive `forbidden`. Applications
    /// with organization-scoped state in companion crates should register an
    /// [`OrganizationDeletionGuard`] so deletion is rejected until that state
    /// is cleaned up.
    pub async fn delete_organization(
        &self,
        actor_id: &str,
        organization_id: &str,
    ) -> OrgResult<()> {
        let actor = self.membership(actor_id, organization_id).await?;
        if !actor.role.can_delete_organization() {
            #[cfg(feature = "audit")]
            self.record_audit(
                actor_id,
                "orgs.organization.delete",
                AuditOutcome::Denied,
                Some(organization_id),
                &[
                    ("organization_id", organization_id),
                    ("role", actor.role.as_str()),
                ],
            )
            .await;
            return Err(OrgError::forbidden(
                "only an organization owner can delete the organization",
            ));
        }
        for guard in &self.deletion_guards {
            match guard.check_delete(organization_id).await {
                Ok(()) => {}
                Err(error) => {
                    #[cfg(feature = "audit")]
                    self.record_audit(
                        actor_id,
                        "orgs.organization.delete",
                        AuditOutcome::Denied,
                        Some(organization_id),
                        &[
                            ("organization_id", organization_id),
                            ("reason", "deletion_guard"),
                        ],
                    )
                    .await;
                    return Err(error);
                }
            }
        }
        self.store
            .delete_organization(organization_id, actor_id)
            .await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            actor_id,
            "orgs.organization.delete",
            AuditOutcome::Success,
            Some(organization_id),
            &[("organization_id", organization_id)],
        )
        .await;
        Ok(())
    }

    /// Transfer ownership from the current owner to an existing member.
    ///
    /// `current_owner_id` must currently have the `owner` role and is demoted
    /// to `admin`; `new_owner_id` must be a different existing member who is
    /// not already an owner and is promoted to `owner`. Other owners, when
    /// there are several, keep their roles, so the organization is never left
    /// without an owner.
    ///
    /// The store performs both role changes in one transaction with
    /// conditional updates. A concurrent demotion, removal, or competing
    /// ownership transfer rolls the whole operation back and returns a
    /// conflict instead of partially applying it.
    ///
    /// This operation targets an existing member; it does not create an
    /// invitation. Use [`OrgService::invite`] and acceptance first. Transfers
    /// are not idempotent: after success the former owner is an admin, and
    /// repeating the same request returns `forbidden`.
    pub async fn transfer_ownership(
        &self,
        organization_id: &str,
        current_owner_id: &str,
        new_owner_id: &str,
    ) -> OrgResult<OwnershipTransfer> {
        if current_owner_id == new_owner_id {
            return Err(OrgError::invalid_input(
                "new owner must be a different user",
            ));
        }
        if new_owner_id.trim().is_empty() {
            return Err(OrgError::invalid_input("new owner id is required"));
        }
        let actor = self.membership(current_owner_id, organization_id).await?;
        if !actor.role.can_transfer_ownership() {
            #[cfg(feature = "audit")]
            self.record_audit(
                current_owner_id,
                "orgs.organization.transfer_ownership",
                AuditOutcome::Denied,
                Some(organization_id),
                &[
                    ("organization_id", organization_id),
                    ("role", actor.role.as_str()),
                ],
            )
            .await;
            return Err(OrgError::forbidden(
                "only the current owner can transfer ownership",
            ));
        }
        let Some(target) = self
            .store
            .find_membership(organization_id, new_owner_id)
            .await?
        else {
            return Err(OrgError::not_found(
                "new owner is not a member of this organization",
            ));
        };
        if target.role == Role::Owner {
            return Err(OrgError::conflict("new owner is already an owner"));
        }
        let now = self.now();
        let (previous_owner, new_owner) = self
            .store
            .transfer_ownership(organization_id, current_owner_id, new_owner_id, now)
            .await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            current_owner_id,
            "orgs.organization.transfer_ownership",
            AuditOutcome::Success,
            Some(organization_id),
            &[
                ("organization_id", organization_id),
                ("previous_owner_id", current_owner_id),
                ("new_owner_id", new_owner_id),
            ],
        )
        .await;
        Ok(OwnershipTransfer {
            organization_id: organization_id.to_owned(),
            previous_owner,
            new_owner,
        })
    }

    /// List organizations the user belongs to.
    pub async fn list_organizations(&self, user_id: &str) -> OrgResult<Vec<Organization>> {
        self.store.list_organizations_for_user(user_id).await
    }

    /// Provision a membership from a trusted server-side integration.
    ///
    /// This hook is intended for SSO automatic joining and similar provisioning
    /// flows. It is deliberately not exposed by [`crate::OrgRouter`]; callers
    /// must authorize the action before calling. The owner role can never be
    /// provisioned automatically. An existing membership is returned unchanged
    /// with its current role, so this method cannot escalate privileges.
    ///
    /// Returns the membership and whether this call created it. Creating a
    /// membership does not change the user's active organization.
    pub async fn provision_membership(
        &self,
        organization_id: &str,
        user_id: &str,
        role: Role,
    ) -> OrgResult<(Membership, bool)> {
        if role == Role::Owner {
            #[cfg(feature = "audit")]
            self.record_audit(
                user_id,
                "orgs.membership.provision",
                AuditOutcome::Denied,
                Some(user_id),
                &[
                    ("organization_id", organization_id),
                    ("role", role.as_str()),
                ],
            )
            .await;
            return Err(OrgError::forbidden(
                "the owner role cannot be provisioned automatically",
            ));
        }
        if user_id.trim().is_empty() {
            return Err(OrgError::invalid_input("user id is required"));
        }
        if self
            .store
            .find_organization(organization_id)
            .await?
            .is_none()
        {
            return Err(OrgError::not_found("organization not found"));
        }
        let now = self.now();
        let (membership, created) = self
            .store
            .create_membership(Membership {
                organization_id: organization_id.to_owned(),
                user_id: user_id.to_owned(),
                role,
                created_at: now,
                updated_at: now,
            })
            .await?;
        if created {
            #[cfg(feature = "audit")]
            self.record_audit(
                user_id,
                "orgs.membership.provision",
                AuditOutcome::Success,
                Some(&membership.user_id),
                &[
                    ("organization_id", &membership.organization_id),
                    ("role", membership.role.as_str()),
                ],
            )
            .await;
        }
        Ok((membership, created))
    }

    /// List every member of an organization. Any member may read the list.
    pub async fn list_members(
        &self,
        actor_id: &str,
        organization_id: &str,
    ) -> OrgResult<Vec<Membership>> {
        self.membership(actor_id, organization_id).await?;
        self.store.list_memberships(organization_id).await
    }

    /// Invite an email address to an organization with a role below the
    /// inviter's role.
    ///
    /// The raw token is returned once in [`NewInvitation`]. Only its digest is
    /// stored. Invitations cannot grant [`Role::Owner`].
    pub async fn invite(
        &self,
        actor_id: &str,
        organization_id: &str,
        email: &str,
        role: Role,
    ) -> OrgResult<NewInvitation> {
        let actor = self.membership(actor_id, organization_id).await?;
        if !actor.role.can_invite(role) {
            #[cfg(feature = "audit")]
            self.record_audit(
                actor_id,
                "orgs.invitation.create",
                AuditOutcome::Denied,
                Some(organization_id),
                &[
                    ("organization_id", organization_id),
                    ("role", role.as_str()),
                ],
            )
            .await;
            return Err(OrgError::forbidden(
                "your role cannot grant this invitation role",
            ));
        }
        let email = normalize_email(email)?;
        let now = self.now();
        let expires_at = now.saturating_add(self.invitation_ttl.as_secs());
        let token = new_invitation_token();
        let invitation = Invitation {
            id: Uuid::new_v4().to_string(),
            organization_id: organization_id.to_owned(),
            email,
            role,
            invited_by: actor_id.to_owned(),
            created_at: now,
            expires_at,
            accepted_at: None,
            accepted_by: None,
            revoked_at: None,
        };
        let record = InvitationRecord {
            token_hash: hash_invitation_token(&token),
            invitation: invitation.clone(),
        };
        self.store.create_invitation(record).await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            actor_id,
            "orgs.invitation.create",
            AuditOutcome::Success,
            Some(&invitation.id),
            &[
                ("organization_id", organization_id),
                ("role", role.as_str()),
            ],
        )
        .await;
        Ok(NewInvitation { invitation, token })
    }

    /// Accept an invitation for the authenticated user.
    ///
    /// The normalized user email must match the invitation email. Acceptance
    /// is single-use and expiry-checked atomically by the store. Accepting does
    /// not change the user's active organization.
    pub async fn accept_invitation(
        &self,
        user_id: &str,
        user_email: &str,
        token: &str,
    ) -> OrgResult<Invitation> {
        let email = normalize_email(user_email)?;
        let token = token.trim();
        if token.is_empty() {
            return Err(OrgError::invitation_invalid());
        }
        let token_hash = hash_invitation_token(token);
        let Some(record) = self
            .store
            .find_invitation_by_token_hash(&token_hash)
            .await?
        else {
            #[cfg(feature = "audit")]
            self.record_audit(
                user_id,
                "orgs.invitation.accept",
                AuditOutcome::Denied,
                None,
                &[],
            )
            .await;
            return Err(OrgError::invitation_invalid());
        };
        let invitation = record.invitation;
        let now = self.now();
        if !invitation.is_pending(now) {
            #[cfg(feature = "audit")]
            self.record_audit(
                user_id,
                "orgs.invitation.accept",
                AuditOutcome::Denied,
                Some(&invitation.id),
                &[("organization_id", invitation.organization_id.as_str())],
            )
            .await;
            return Err(OrgError::invitation_invalid());
        }
        if invitation.role == Role::Owner {
            #[cfg(feature = "audit")]
            self.record_audit(
                user_id,
                "orgs.invitation.accept",
                AuditOutcome::Denied,
                Some(&invitation.id),
                &[
                    ("organization_id", invitation.organization_id.as_str()),
                    ("role", invitation.role.as_str()),
                ],
            )
            .await;
            return Err(OrgError::forbidden(
                "invitations cannot grant the owner role",
            ));
        }
        if invitation.email != email {
            #[cfg(feature = "audit")]
            self.record_audit(
                user_id,
                "orgs.invitation.accept",
                AuditOutcome::Denied,
                Some(&invitation.id),
                &[("organization_id", invitation.organization_id.as_str())],
            )
            .await;
            return Err(OrgError::forbidden(
                "invitation was issued for a different email address",
            ));
        }
        if self
            .store
            .find_membership(&invitation.organization_id, user_id)
            .await?
            .is_some()
        {
            let _ = self
                .store
                .revoke_invitation(&invitation.organization_id, &invitation.id, now)
                .await;
            #[cfg(feature = "audit")]
            self.record_audit(
                user_id,
                "orgs.invitation.accept",
                AuditOutcome::Denied,
                Some(&invitation.id),
                &[("organization_id", invitation.organization_id.as_str())],
            )
            .await;
            return Err(OrgError::conflict(
                "user is already a member of this organization",
            ));
        }
        match self
            .store
            .accept_invitation(&token_hash, user_id, &email, now)
            .await
        {
            Ok(Some(accepted)) => {
                #[cfg(feature = "audit")]
                self.record_audit(
                    user_id,
                    "orgs.invitation.accept",
                    AuditOutcome::Success,
                    Some(&accepted.id),
                    &[
                        ("organization_id", accepted.organization_id.as_str()),
                        ("role", accepted.role.as_str()),
                    ],
                )
                .await;
                Ok(accepted)
            }
            Ok(None) => {
                #[cfg(feature = "audit")]
                self.record_audit(
                    user_id,
                    "orgs.invitation.accept",
                    AuditOutcome::Denied,
                    Some(&invitation.id),
                    &[("organization_id", invitation.organization_id.as_str())],
                )
                .await;
                Err(OrgError::invitation_invalid())
            }
            Err(error) => {
                #[cfg(feature = "audit")]
                self.record_audit(
                    user_id,
                    "orgs.invitation.accept",
                    AuditOutcome::Denied,
                    Some(&invitation.id),
                    &[("organization_id", invitation.organization_id.as_str())],
                )
                .await;
                Err(error)
            }
        }
    }

    /// List invitations for an organization. Owners and admins may list them.
    pub async fn list_invitations(
        &self,
        actor_id: &str,
        organization_id: &str,
    ) -> OrgResult<Vec<Invitation>> {
        let actor = self.membership(actor_id, organization_id).await?;
        if !actor.role.can_manage_invitations() {
            #[cfg(feature = "audit")]
            self.record_audit(
                actor_id,
                "orgs.invitation.list",
                AuditOutcome::Denied,
                Some(organization_id),
                &[("organization_id", organization_id)],
            )
            .await;
            return Err(OrgError::forbidden(
                "only owners and admins can list invitations",
            ));
        }
        self.store.list_invitations(organization_id).await
    }

    /// Revoke a pending invitation.
    ///
    /// Revocation follows the invitation grant policy: owners may revoke admin
    /// or member invitations, admins may revoke member invitations.
    pub async fn revoke_invitation(
        &self,
        actor_id: &str,
        organization_id: &str,
        invitation_id: &str,
    ) -> OrgResult<()> {
        let actor = self.membership(actor_id, organization_id).await?;
        if !actor.role.can_manage_invitations() {
            #[cfg(feature = "audit")]
            self.record_audit(
                actor_id,
                "orgs.invitation.revoke",
                AuditOutcome::Denied,
                Some(invitation_id),
                &[("organization_id", organization_id)],
            )
            .await;
            return Err(OrgError::forbidden(
                "only owners and admins can revoke invitations",
            ));
        }
        let Some(invitation) = self
            .store
            .find_invitation(organization_id, invitation_id)
            .await?
        else {
            return Err(OrgError::not_found("invitation not found"));
        };
        let now = self.now();
        if !invitation.is_pending(now) {
            return Err(OrgError::conflict("invitation is no longer pending"));
        }
        if !actor.role.can_invite(invitation.role) {
            #[cfg(feature = "audit")]
            self.record_audit(
                actor_id,
                "orgs.invitation.revoke",
                AuditOutcome::Denied,
                Some(invitation_id),
                &[
                    ("organization_id", organization_id),
                    ("role", invitation.role.as_str()),
                ],
            )
            .await;
            return Err(OrgError::forbidden(
                "your role cannot revoke this invitation",
            ));
        }
        self.store
            .revoke_invitation(organization_id, invitation_id, now)
            .await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            actor_id,
            "orgs.invitation.revoke",
            AuditOutcome::Success,
            Some(invitation_id),
            &[
                ("organization_id", organization_id),
                ("role", invitation.role.as_str()),
            ],
        )
        .await;
        Ok(())
    }

    /// Change a member's role. Only owners may change roles.
    ///
    /// Owners may grant `Owner`, `Admin`, or `Member`. The last owner cannot
    /// be demoted. Promote another member to owner before changing the last
    /// owner's role.
    pub async fn change_role(
        &self,
        actor_id: &str,
        organization_id: &str,
        member_id: &str,
        role: Role,
    ) -> OrgResult<Membership> {
        let actor = self.membership(actor_id, organization_id).await?;
        if !actor.role.can_change_roles() {
            #[cfg(feature = "audit")]
            self.record_audit(
                actor_id,
                "orgs.membership.role_change",
                AuditOutcome::Denied,
                Some(member_id),
                &[
                    ("organization_id", organization_id),
                    ("role", role.as_str()),
                ],
            )
            .await;
            return Err(OrgError::forbidden("only owners can change roles"));
        }
        let Some(target) = self
            .store
            .find_membership(organization_id, member_id)
            .await?
        else {
            return Err(OrgError::not_found("member not found"));
        };
        let previous_role = target.role;
        if previous_role == Role::Owner
            && role != Role::Owner
            && self.owner_count(organization_id).await? <= 1
        {
            #[cfg(feature = "audit")]
            self.record_audit(
                actor_id,
                "orgs.membership.role_change",
                AuditOutcome::Denied,
                Some(member_id),
                &[
                    ("organization_id", organization_id),
                    ("role", role.as_str()),
                ],
            )
            .await;
            return Err(OrgError::conflict("the last owner cannot be demoted"));
        }
        let now = self.now();
        self.store
            .update_membership_role(organization_id, member_id, role, now)
            .await?;
        let updated = Membership {
            role,
            updated_at: now,
            ..target
        };
        #[cfg(feature = "audit")]
        self.record_audit(
            actor_id,
            "orgs.membership.role_change",
            AuditOutcome::Success,
            Some(member_id),
            &[
                ("organization_id", organization_id),
                ("from_role", previous_role.as_str()),
                ("to_role", role.as_str()),
            ],
        )
        .await;
        Ok(updated)
    }

    /// Remove a member, or let a member leave.
    ///
    /// Owners may remove members with any role. Admins may remove only
    /// members. Members may remove only themselves. The last owner cannot be
    /// removed or leave until another owner exists.
    pub async fn remove_member(
        &self,
        actor_id: &str,
        organization_id: &str,
        member_id: &str,
    ) -> OrgResult<()> {
        let actor = self.membership(actor_id, organization_id).await?;
        let Some(target) = self
            .store
            .find_membership(organization_id, member_id)
            .await?
        else {
            return Err(OrgError::not_found("member not found"));
        };
        let self_removal = actor_id == member_id;
        if !self_removal && !actor.role.can_remove(target.role) {
            #[cfg(feature = "audit")]
            self.record_audit(
                actor_id,
                "orgs.membership.remove",
                AuditOutcome::Denied,
                Some(member_id),
                &[
                    ("organization_id", organization_id),
                    ("role", target.role.as_str()),
                ],
            )
            .await;
            return Err(OrgError::forbidden("your role cannot remove this member"));
        }
        if target.role == Role::Owner && self.owner_count(organization_id).await? <= 1 {
            #[cfg(feature = "audit")]
            self.record_audit(
                actor_id,
                "orgs.membership.remove",
                AuditOutcome::Denied,
                Some(member_id),
                &[
                    ("organization_id", organization_id),
                    ("role", target.role.as_str()),
                ],
            )
            .await;
            let detail = if self_removal {
                "the last owner cannot leave; promote another owner first"
            } else {
                "the last owner cannot be removed"
            };
            return Err(OrgError::conflict(detail));
        }
        self.store
            .remove_membership(organization_id, member_id)
            .await?;
        let _ = self
            .store
            .clear_active_organization(member_id, organization_id)
            .await;
        #[cfg(feature = "audit")]
        self.record_audit(
            actor_id,
            "orgs.membership.remove",
            AuditOutcome::Success,
            Some(member_id),
            &[
                ("organization_id", organization_id),
                ("role", target.role.as_str()),
            ],
        )
        .await;
        Ok(())
    }

    /// Explicitly select the user's active organization.
    ///
    /// The user must already be a member. Client-provided ids are never
    /// trusted without this membership check.
    pub async fn switch_active_organization(
        &self,
        user_id: &str,
        organization_id: &str,
    ) -> OrgResult<ActiveOrganization> {
        #[cfg(not(feature = "audit"))]
        self.membership(user_id, organization_id).await?;
        #[cfg(feature = "audit")]
        if let Err(error) = self.membership(user_id, organization_id).await {
            #[cfg(feature = "audit")]
            self.record_audit(
                user_id,
                "orgs.active_organization.switch",
                AuditOutcome::Denied,
                Some(organization_id),
                &[("organization_id", organization_id)],
            )
            .await;
            return Err(error);
        }
        let active = ActiveOrganization {
            user_id: user_id.to_owned(),
            organization_id: organization_id.to_owned(),
            selected_at: self.now(),
        };
        self.store.set_active_organization(active.clone()).await?;
        #[cfg(feature = "audit")]
        self.record_audit(
            user_id,
            "orgs.active_organization.switch",
            AuditOutcome::Success,
            Some(organization_id),
            &[("organization_id", organization_id)],
        )
        .await;
        Ok(active)
    }

    /// Return the user's explicitly selected active organization.
    ///
    /// Stale selections for organizations the user no longer belongs to are
    /// cleared and reported as `None`.
    pub async fn active_organization(&self, user_id: &str) -> OrgResult<Option<Organization>> {
        let Some(active) = self.store.find_active_organization(user_id).await? else {
            return Ok(None);
        };
        if self
            .store
            .find_membership(&active.organization_id, user_id)
            .await?
            .is_none()
        {
            let _ = self
                .store
                .clear_active_organization(user_id, &active.organization_id)
                .await;
            return Ok(None);
        }
        self.store.find_organization(&active.organization_id).await
    }

    async fn owner_count(&self, organization_id: &str) -> OrgResult<usize> {
        Ok(self
            .store
            .list_memberships(organization_id)
            .await?
            .into_iter()
            .filter(|membership| membership.role == Role::Owner)
            .count())
    }
}

fn normalize_organization_name(name: &str) -> OrgResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
        return Err(OrgError::invalid_input(
            "organization name must be 1-128 printable characters",
        ));
    }
    Ok(name.to_owned())
}

fn normalize_email(email: &str) -> OrgResult<String> {
    let email = email.trim().to_ascii_lowercase();
    if email.is_empty()
        || email.len() > 320
        || !email.contains('@')
        || email
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(OrgError::invalid_input("email address is invalid"));
    }
    Ok(email)
}

fn new_invitation_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub(crate) fn hash_invitation_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut output = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitation_tokens_hash_to_hex_digests() {
        let token = "not-a-real-token";
        let hash = hash_invitation_token(token);
        assert_eq!(hash.len(), 64);
        assert!(hash.chars().all(|character| character.is_ascii_hexdigit()));
        assert_ne!(hash, token);
    }

    #[test]
    fn organization_names_and_emails_are_validated() {
        assert_eq!(normalize_organization_name("  Acme  ").unwrap(), "Acme");
        assert!(normalize_organization_name("   ").is_err());
        assert!(normalize_organization_name("Acme\nLabs").is_err());
        assert!(normalize_organization_name(&"x".repeat(129)).is_err());
        assert_eq!(
            normalize_organization_name(&"x".repeat(128)).unwrap(),
            "x".repeat(128)
        );
        assert_eq!(
            normalize_email("  Alice@Example.COM ").unwrap(),
            "alice@example.com"
        );
        assert!(normalize_email("missing-at").is_err());
    }
}
