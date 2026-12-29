//! Pluggable organization, membership, invitation, and active-organization
//! persistence.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::error::{OrgError, OrgResult};
use crate::model::{
    ActiveOrganization, Invitation, InvitationRecord, Membership, Organization, Role,
};

/// A boxed organization-store future.
pub type OrgStoreFuture<'a, T> = Pin<Box<dyn Future<Output = OrgResult<T>> + Send + 'a>>;

/// Application-owned organization persistence.
///
/// Stores keep only the invitation token digest. Raw tokens never reach this
/// trait. The service validates roles and business rules; stores enforce the
/// invitation single-use, expiry, email-binding, and owner-role invariants
/// needed for safe concurrent acceptance.
pub trait OrgStore: Send + Sync + 'static {
    /// Create an organization and its owner membership atomically.
    fn create_organization<'a>(
        &'a self,
        organization: Organization,
        owner: Membership,
    ) -> OrgStoreFuture<'a, ()>;
    /// Find an organization by id.
    fn find_organization<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<Organization>>;
    /// Replace an organization's display name and return the updated record.
    ///
    /// Names are normalized and authorized by [`OrgService`] before this
    /// method is called. The default implementation returns an unsupported
    /// error so existing custom stores keep compiling; override it to enable
    /// organization renaming.
    ///
    /// Returns `not_found` when the organization does not exist.
    ///
    /// [`OrgService`]: crate::OrgService
    fn rename_organization<'a>(
        &'a self,
        organization_id: &'a str,
        name: &'a str,
        updated_at: u64,
    ) -> OrgStoreFuture<'a, Organization> {
        let _ = (organization_id, name, updated_at);
        Box::pin(async move {
            Err(OrgError::internal(
                "organization store does not support organization renaming",
            ))
        })
    }
    /// Atomically delete an organization and every organization-owned row.
    ///
    /// This must remove the organization, its memberships, its invitations,
    /// and every active-organization selection that points at it in one
    /// transaction. It must re-check that `owner_id` still has the `owner`
    /// role at delete time so a concurrent demotion cannot delete the
    /// organization with stale authority.
    ///
    /// Returns `not_found` when the organization does not exist and
    /// `forbidden` when `owner_id` is not an owner. The default
    /// implementation returns an unsupported error so existing custom stores
    /// keep compiling; override it to enable deletion.
    fn delete_organization<'a>(
        &'a self,
        organization_id: &'a str,
        owner_id: &'a str,
    ) -> OrgStoreFuture<'a, ()> {
        let _ = (organization_id, owner_id);
        Box::pin(async move {
            Err(OrgError::internal(
                "organization store does not support organization deletion",
            ))
        })
    }
    /// Atomically transfer ownership from one existing owner to one member.
    ///
    /// The store must verify that `current_owner_id` is still an owner and
    /// that `new_owner_id` is an existing member who is not already an owner,
    /// then demote the current owner to `admin` and promote the new owner to
    /// `owner` in one transaction. On success it returns the updated
    /// `(previous_owner, new_owner)` memberships. On a precondition or
    /// concurrency conflict it must roll back without changing either
    /// membership and return a conflict error.
    ///
    /// The default implementation returns an unsupported error so existing
    /// custom stores keep compiling; override it to enable ownership transfer.
    fn transfer_ownership<'a>(
        &'a self,
        organization_id: &'a str,
        current_owner_id: &'a str,
        new_owner_id: &'a str,
        updated_at: u64,
    ) -> OrgStoreFuture<'a, (Membership, Membership)> {
        let _ = (organization_id, current_owner_id, new_owner_id, updated_at);
        Box::pin(async move {
            Err(OrgError::internal(
                "organization store does not support ownership transfer",
            ))
        })
    }
    /// List organizations the user belongs to.
    fn list_organizations_for_user<'a>(
        &'a self,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, Vec<Organization>>;
    /// Find one membership.
    fn find_membership<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<Membership>>;
    /// List every membership in one organization.
    fn list_memberships<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, Vec<Membership>>;
    /// Replace the role of an existing membership.
    fn update_membership_role<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
        role: Role,
        updated_at: u64,
    ) -> OrgStoreFuture<'a, ()>;
    /// Remove an existing membership.
    fn remove_membership<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, ()>;
    /// Insert a membership if it does not already exist.
    ///
    /// This is a trusted server-side provisioning hook for integrations such as
    /// SSO automatic joining. An existing membership is returned unchanged with
    /// `false` for the created flag. Stores must make the check atomic so
    /// concurrent provisioning cannot create duplicate rows or change an
    /// existing role. The default implementation returns an unsupported error
    /// so existing custom stores keep compiling; override it to support direct
    /// provisioning.
    fn create_membership<'a>(
        &'a self,
        membership: Membership,
    ) -> OrgStoreFuture<'a, (Membership, bool)> {
        let _ = membership;
        Box::pin(async move {
            Err(OrgError::internal(
                "organization store does not support membership provisioning",
            ))
        })
    }
    /// Insert a new invitation record containing only a token digest.
    fn create_invitation<'a>(&'a self, record: InvitationRecord) -> OrgStoreFuture<'a, ()>;
    /// Find an invitation by raw-token digest.
    fn find_invitation_by_token_hash<'a>(
        &'a self,
        token_hash: &'a str,
    ) -> OrgStoreFuture<'a, Option<InvitationRecord>>;
    /// Find an invitation inside one organization by id.
    fn find_invitation<'a>(
        &'a self,
        organization_id: &'a str,
        invitation_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<Invitation>>;
    /// List all invitations in one organization.
    fn list_invitations<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, Vec<Invitation>>;
    /// Mark a pending invitation as revoked.
    fn revoke_invitation<'a>(
        &'a self,
        organization_id: &'a str,
        invitation_id: &'a str,
        revoked_at: u64,
    ) -> OrgStoreFuture<'a, ()>;
    /// Atomically accept an invitation for one user and create its membership.
    ///
    /// The invitation must match the digest, normalized email, be pending and
    /// unexpired, and must not grant the owner role. The membership role and
    /// organization come from the invitation, never from the caller. Returns
    /// `None` without changes when the invitation is missing, expired, revoked,
    /// already accepted, for another email, or for the owner role. An existing
    /// membership returns a conflict without consuming the invitation.
    fn accept_invitation<'a>(
        &'a self,
        token_hash: &'a str,
        user_id: &'a str,
        user_email: &'a str,
        now: u64,
    ) -> OrgStoreFuture<'a, Option<Invitation>>;
    /// Find the user's explicitly selected active organization.
    fn find_active_organization<'a>(
        &'a self,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<ActiveOrganization>>;
    /// Persist a user's active organization selection.
    fn set_active_organization<'a>(&'a self, active: ActiveOrganization) -> OrgStoreFuture<'a, ()>;
    /// Clear one user's selection when it points at `organization_id`.
    fn clear_active_organization<'a>(
        &'a self,
        user_id: &'a str,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, ()>;
}

/// A safety check consulted before an organization is deleted.
///
/// `keldstone-orgs` owns only its own four tables. Companion crates keep
/// organization-scoped state elsewhere, for example SSO connections and
/// pending logins in `keldstone-auth-sso` or tokens/users/groups in
/// `keldstone-scim`. Deleting an organization cannot automatically remove that
/// state, and this crate cannot depend on those companion crates.
///
/// Applications using such integrations should register a guard with
/// [`OrgService::with_deletion_guard`] that rejects deletion until the
/// application has removed the external state, or that otherwise documents
/// and enforces an application-owned cleanup contract. A guard is invoked
/// only after the caller has been verified as an organization owner, before
/// any organization-owned row is deleted. Return any error, typically
/// [`OrgError::conflict`], to veto deletion. Guards must not mutate state.
///
/// Without a guard, organization deletion only cleans this crate's tables and
/// leaves companion tables untouched. Those rows are organization-scoped by
/// id and are not transferred to another organization, but they must be
/// cleaned up by the application.
///
/// [`OrgService::with_deletion_guard`]: crate::OrgService::with_deletion_guard
pub trait OrganizationDeletionGuard: Send + Sync + 'static {
    /// Return an error to reject deletion of `organization_id`.
    fn check_delete<'a>(&'a self, organization_id: &'a str) -> OrgStoreFuture<'a, ()>;
}

impl<T: OrganizationDeletionGuard + ?Sized> OrganizationDeletionGuard for Arc<T> {
    fn check_delete<'a>(&'a self, organization_id: &'a str) -> OrgStoreFuture<'a, ()> {
        (**self).check_delete(organization_id)
    }
}

/// In-memory organization store for tests and single-process applications.
#[derive(Clone, Default)]
pub struct MemoryOrgStore {
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    organizations: HashMap<String, Organization>,
    memberships: HashMap<(String, String), Membership>,
    invitations: HashMap<String, InvitationRecord>,
    active: HashMap<String, ActiveOrganization>,
}

impl MemoryOrgStore {
    /// Create an empty store.
    pub fn new() -> Self {
        Self::default()
    }
}

fn store_unavailable() -> OrgError {
    OrgError::internal("organization store unavailable")
}

fn membership_key(organization_id: &str, user_id: &str) -> (String, String) {
    (organization_id.to_owned(), user_id.to_owned())
}

impl OrgStore for MemoryOrgStore {
    fn create_organization<'a>(
        &'a self,
        organization: Organization,
        owner: Membership,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if state.organizations.contains_key(&organization.id) {
                return Err(OrgError::conflict("organization already exists"));
            }
            let key = membership_key(&owner.organization_id, &owner.user_id);
            if state.memberships.contains_key(&key) {
                return Err(OrgError::conflict("membership already exists"));
            }
            state
                .organizations
                .insert(organization.id.clone(), organization);
            state.memberships.insert(key, owner);
            Ok(())
        })
    }

    fn find_organization<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<Organization>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .organizations
                .get(organization_id)
                .cloned())
        })
    }

    fn rename_organization<'a>(
        &'a self,
        organization_id: &'a str,
        name: &'a str,
        updated_at: u64,
    ) -> OrgStoreFuture<'a, Organization> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let organization = state
                .organizations
                .get_mut(organization_id)
                .ok_or_else(|| OrgError::not_found("organization not found"))?;
            organization.name = name.to_owned();
            organization.updated_at = updated_at;
            Ok(organization.clone())
        })
    }

    fn list_organizations_for_user<'a>(
        &'a self,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, Vec<Organization>> {
        Box::pin(async move {
            let state = self.state.lock().map_err(|_| store_unavailable())?;
            let mut organizations = state
                .memberships
                .values()
                .filter(|membership| membership.user_id == user_id)
                .filter_map(|membership| {
                    state
                        .organizations
                        .get(&membership.organization_id)
                        .cloned()
                })
                .collect::<Vec<_>>();
            organizations.sort_by(|left, right| {
                right
                    .created_at
                    .cmp(&left.created_at)
                    .then_with(|| left.id.cmp(&right.id))
            });
            Ok(organizations)
        })
    }

    fn find_membership<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<Membership>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .memberships
                .get(&membership_key(organization_id, user_id))
                .cloned())
        })
    }

    fn list_memberships<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, Vec<Membership>> {
        Box::pin(async move {
            let state = self.state.lock().map_err(|_| store_unavailable())?;
            let mut memberships = state
                .memberships
                .values()
                .filter(|membership| membership.organization_id == organization_id)
                .cloned()
                .collect::<Vec<_>>();
            sort_memberships(&mut memberships);
            Ok(memberships)
        })
    }

    fn update_membership_role<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
        role: Role,
        updated_at: u64,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let membership = state
                .memberships
                .get_mut(&membership_key(organization_id, user_id))
                .ok_or_else(|| OrgError::not_found("membership not found"))?;
            membership.role = role;
            membership.updated_at = updated_at;
            Ok(())
        })
    }

    fn remove_membership<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            self.state
                .lock()
                .map_err(|_| store_unavailable())?
                .memberships
                .remove(&membership_key(organization_id, user_id))
                .map(|_| ())
                .ok_or_else(|| OrgError::not_found("membership not found"))
        })
    }

    fn delete_organization<'a>(
        &'a self,
        organization_id: &'a str,
        owner_id: &'a str,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if !state.organizations.contains_key(organization_id) {
                return Err(OrgError::not_found("organization not found"));
            }
            let owner = state
                .memberships
                .get(&membership_key(organization_id, owner_id));
            if owner.is_none_or(|membership| membership.role != Role::Owner) {
                return Err(OrgError::forbidden(
                    "only organization owners can delete the organization",
                ));
            }
            state
                .active
                .retain(|_, active| active.organization_id != organization_id);
            state
                .invitations
                .retain(|_, record| record.invitation.organization_id != organization_id);
            state.memberships.retain(|key, _| key.0 != organization_id);
            state.organizations.remove(organization_id);
            Ok(())
        })
    }

    fn transfer_ownership<'a>(
        &'a self,
        organization_id: &'a str,
        current_owner_id: &'a str,
        new_owner_id: &'a str,
        updated_at: u64,
    ) -> OrgStoreFuture<'a, (Membership, Membership)> {
        Box::pin(async move {
            if current_owner_id == new_owner_id {
                return Err(OrgError::invalid_input(
                    "new owner must be a different user",
                ));
            }
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if !state.organizations.contains_key(organization_id) {
                return Err(OrgError::not_found("organization not found"));
            }
            let current_key = membership_key(organization_id, current_owner_id);
            let new_key = membership_key(organization_id, new_owner_id);
            if state
                .memberships
                .get(&current_key)
                .is_none_or(|membership| membership.role != Role::Owner)
            {
                return Err(OrgError::conflict(
                    "only the current owner can transfer ownership",
                ));
            }
            match state.memberships.get(&new_key) {
                None => return Err(OrgError::not_found("member not found")),
                Some(membership) if membership.role == Role::Owner => {
                    return Err(OrgError::conflict("new owner is already an owner"));
                }
                Some(_) => {}
            }
            let previous_owner = {
                let membership = state
                    .memberships
                    .get_mut(&current_key)
                    .ok_or_else(store_unavailable)?;
                membership.role = Role::Admin;
                membership.updated_at = updated_at;
                membership.clone()
            };
            let new_owner = {
                let membership = state
                    .memberships
                    .get_mut(&new_key)
                    .ok_or_else(store_unavailable)?;
                membership.role = Role::Owner;
                membership.updated_at = updated_at;
                membership.clone()
            };
            Ok((previous_owner, new_owner))
        })
    }

    fn create_membership<'a>(
        &'a self,
        membership: Membership,
    ) -> OrgStoreFuture<'a, (Membership, bool)> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if !state
                .organizations
                .contains_key(&membership.organization_id)
            {
                return Err(OrgError::not_found("organization not found"));
            }
            let key = membership_key(&membership.organization_id, &membership.user_id);
            if let Some(existing) = state.memberships.get(&key) {
                return Ok((existing.clone(), false));
            }
            state.memberships.insert(key, membership.clone());
            Ok((membership, true))
        })
    }

    fn create_invitation<'a>(&'a self, record: InvitationRecord) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if state.invitations.contains_key(&record.token_hash) {
                return Err(OrgError::conflict("invitation token already exists"));
            }
            if state
                .invitations
                .values()
                .any(|existing| existing.invitation.id == record.invitation.id)
            {
                return Err(OrgError::conflict("invitation already exists"));
            }
            state.invitations.insert(record.token_hash.clone(), record);
            Ok(())
        })
    }

    fn find_invitation_by_token_hash<'a>(
        &'a self,
        token_hash: &'a str,
    ) -> OrgStoreFuture<'a, Option<InvitationRecord>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .invitations
                .get(token_hash)
                .cloned())
        })
    }

    fn find_invitation<'a>(
        &'a self,
        organization_id: &'a str,
        invitation_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<Invitation>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .invitations
                .values()
                .find(|record| {
                    record.invitation.id == invitation_id
                        && record.invitation.organization_id == organization_id
                })
                .map(|record| record.invitation.clone()))
        })
    }

    fn list_invitations<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, Vec<Invitation>> {
        Box::pin(async move {
            let state = self.state.lock().map_err(|_| store_unavailable())?;
            let mut invitations = state
                .invitations
                .values()
                .filter(|record| record.invitation.organization_id == organization_id)
                .map(|record| record.invitation.clone())
                .collect::<Vec<_>>();
            invitations.sort_by(|left, right| {
                right
                    .created_at
                    .cmp(&left.created_at)
                    .then_with(|| left.id.cmp(&right.id))
            });
            Ok(invitations)
        })
    }

    fn revoke_invitation<'a>(
        &'a self,
        organization_id: &'a str,
        invitation_id: &'a str,
        revoked_at: u64,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let record = state
                .invitations
                .values_mut()
                .find(|record| {
                    record.invitation.id == invitation_id
                        && record.invitation.organization_id == organization_id
                })
                .ok_or_else(|| OrgError::not_found("invitation not found"))?;
            if record.invitation.accepted_at.is_none() && record.invitation.revoked_at.is_none() {
                record.invitation.revoked_at = Some(revoked_at);
            }
            Ok(())
        })
    }

    fn accept_invitation<'a>(
        &'a self,
        token_hash: &'a str,
        user_id: &'a str,
        user_email: &'a str,
        now: u64,
    ) -> OrgStoreFuture<'a, Option<Invitation>> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let Some(record) = state.invitations.get(token_hash).cloned() else {
                return Ok(None);
            };
            if !record.invitation.is_pending(now)
                || record.invitation.email != user_email
                || record.invitation.role == Role::Owner
            {
                return Ok(None);
            }
            let key = membership_key(&record.invitation.organization_id, user_id);
            if state.memberships.contains_key(&key) {
                return Err(OrgError::conflict(
                    "user is already a member of this organization",
                ));
            }
            let membership = Membership {
                organization_id: record.invitation.organization_id.clone(),
                user_id: user_id.to_owned(),
                role: record.invitation.role,
                created_at: now,
                updated_at: now,
            };
            let accepted = {
                let invitation = &mut state
                    .invitations
                    .get_mut(token_hash)
                    .ok_or_else(store_unavailable)?
                    .invitation;
                invitation.accepted_at = Some(now);
                invitation.accepted_by = Some(user_id.to_owned());
                invitation.clone()
            };
            state.memberships.insert(key, membership);
            Ok(Some(accepted))
        })
    }

    fn find_active_organization<'a>(
        &'a self,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<ActiveOrganization>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .active
                .get(user_id)
                .cloned())
        })
    }

    fn set_active_organization<'a>(&'a self, active: ActiveOrganization) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            self.state
                .lock()
                .map_err(|_| store_unavailable())?
                .active
                .insert(active.user_id.clone(), active);
            Ok(())
        })
    }

    fn clear_active_organization<'a>(
        &'a self,
        user_id: &'a str,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let matches = state
                .active
                .get(user_id)
                .is_some_and(|active| active.organization_id == organization_id);
            if matches {
                state.active.remove(user_id);
            }
            Ok(())
        })
    }
}

pub(crate) fn sort_memberships(memberships: &mut [Membership]) {
    memberships.sort_by(|left, right| {
        right
            .role
            .rank()
            .cmp(&left.role.rank())
            .then_with(|| left.user_id.cmp(&right.user_id))
    });
}
