//! Organization, membership, invitation, active-organization, and
//! ownership-transfer models.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A member's role inside one organization.
///
/// Roles are ordered from least to most privileged: `Member`, `Admin`,
/// `Owner`. Route guards use [`Role::at_least`] for minimum-role checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Full control over the organization, including role changes.
    Owner,
    /// Can invite and remove members with a lower role.
    Admin,
    /// Standard member access.
    Member,
}

impl Role {
    /// Every role, ordered from most to least privileged.
    pub const ALL: [Role; 3] = [Role::Owner, Role::Admin, Role::Member];

    /// Stable storage and audit representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Admin => "admin",
            Role::Member => "member",
        }
    }

    /// Parse a stored or API role value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "owner" => Some(Role::Owner),
            "admin" => Some(Role::Admin),
            "member" => Some(Role::Member),
            _ => None,
        }
    }

    /// Numeric privilege rank; higher values are more privileged.
    pub fn rank(self) -> u8 {
        match self {
            Role::Owner => 2,
            Role::Admin => 1,
            Role::Member => 0,
        }
    }

    /// Whether this role is at least as privileged as `minimum`.
    pub fn at_least(self, minimum: Role) -> bool {
        self.rank() >= minimum.rank()
    }

    /// Whether this role may invite a member with the requested role.
    ///
    /// Invitations can only grant a role strictly below the inviter's role and
    /// can never grant [`Role::Owner`]. Owners may invite admins or members;
    /// admins may invite members; members cannot invite.
    pub fn can_invite(self, invited: Role) -> bool {
        invited != Role::Owner && self.rank() > invited.rank()
    }

    /// Whether this role may list or revoke invitations.
    pub fn can_manage_invitations(self) -> bool {
        self.at_least(Role::Admin)
    }

    /// Whether this role may change another membership's role.
    ///
    /// Only owners may change roles. Ownership can be granted by an owner,
    /// subject to the last-owner constraint enforced by [`OrgService`].
    ///
    /// [`OrgService`]: crate::OrgService
    pub fn can_change_roles(self) -> bool {
        self == Role::Owner
    }

    /// Whether this role may remove a member with the target role.
    ///
    /// Self-removal (leaving) is handled separately by [`OrgService`].
    ///
    /// [`OrgService`]: crate::OrgService
    pub fn can_remove(self, target: Role) -> bool {
        match self {
            Role::Owner => true,
            Role::Admin => target == Role::Member,
            Role::Member => false,
        }
    }

    /// Whether this role may rename the organization.
    pub fn can_rename_organization(self) -> bool {
        self.at_least(Role::Admin)
    }

    /// Whether this role may delete the organization.
    pub fn can_delete_organization(self) -> bool {
        self == Role::Owner
    }

    /// Whether this role may transfer the organization's ownership.
    pub fn can_transfer_ownership(self) -> bool {
        self == Role::Owner
    }
}

impl fmt::Display for Role {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// An organization record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Organization {
    /// Stable organization id.
    pub id: String,
    /// Human-readable organization name.
    pub name: String,
    /// Creation time as Unix seconds.
    #[schemars(with = "u32")]
    pub created_at: u64,
    /// Last mutation time as Unix seconds.
    #[schemars(with = "u32")]
    pub updated_at: u64,
}

/// The membership linking one user to one organization with one role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Membership {
    /// Owning organization id.
    pub organization_id: String,
    /// Member user id.
    pub user_id: String,
    /// Current role in the organization.
    pub role: Role,
    /// Membership creation time as Unix seconds.
    #[schemars(with = "u32")]
    pub created_at: u64,
    /// Last role/record update time as Unix seconds.
    #[schemars(with = "u32")]
    pub updated_at: u64,
}

/// The result of a successful ownership transfer.
///
/// The previous owner is demoted to `admin` and the new owner is promoted to
/// `owner` in the same store transaction. Other owners, when present, keep
/// their roles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OwnershipTransfer {
    /// Organization whose ownership changed.
    pub organization_id: String,
    /// The former owner, now an administrator.
    pub previous_owner: Membership,
    /// The new owner.
    pub new_owner: Membership,
}

/// A pending, accepted, revoked, or expired organization invitation.
///
/// The raw invitation token is never part of this public model. It is returned
/// once in [`NewInvitation`] and only its SHA-256 digest is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Invitation {
    /// Stable invitation id.
    pub id: String,
    /// Organization the invitation belongs to.
    pub organization_id: String,
    /// Normalized invitee email address.
    pub email: String,
    /// Role granted on acceptance.
    pub role: Role,
    /// User id that created the invitation.
    pub invited_by: String,
    /// Creation time as Unix seconds.
    #[schemars(with = "u32")]
    pub created_at: u64,
    /// Expiry time as Unix seconds.
    #[schemars(with = "u32")]
    pub expires_at: u64,
    /// Acceptance time as Unix seconds.
    #[schemars(with = "Option<u32>")]
    pub accepted_at: Option<u64>,
    /// User id that accepted the invitation.
    pub accepted_by: Option<String>,
    /// Revocation time as Unix seconds.
    #[schemars(with = "Option<u32>")]
    pub revoked_at: Option<u64>,
}

impl Invitation {
    /// Whether the invitation is still pending at `now`.
    pub fn is_pending(&self, now: u64) -> bool {
        self.accepted_at.is_none() && self.revoked_at.is_none() && self.expires_at > now
    }

    /// Whether the invitation has expired without being accepted.
    pub fn is_expired(&self, now: u64) -> bool {
        self.accepted_at.is_none() && self.revoked_at.is_none() && self.expires_at <= now
    }
}

/// A newly created invitation returned once from the service.
///
/// `token` is shown exactly once. It is redacted by [`Debug`], but it is still
/// serialized by the router's invite response so applications without a mailer
/// can deliver it manually. Do not log or persist this value.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NewInvitation {
    /// Public invitation metadata.
    pub invitation: Invitation,
    /// One-time raw invitation token.
    pub token: String,
}

impl fmt::Debug for NewInvitation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NewInvitation")
            .field("invitation", &self.invitation)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Store-level invitation record containing the token digest.
///
/// The digest is not a token plaintext: the service stores only the SHA-256
/// digest of the high-entropy raw token. The field is still redacted by
/// [`Debug`] to avoid accidental credential-equivalent output.
#[derive(Clone, PartialEq, Eq)]
pub struct InvitationRecord {
    /// Public invitation metadata.
    pub invitation: Invitation,
    /// Hex-encoded SHA-256 digest of the raw invitation token.
    pub token_hash: String,
}

impl fmt::Debug for InvitationRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InvitationRecord")
            .field("invitation", &self.invitation)
            .field("token_hash", &"<redacted>")
            .finish()
    }
}

/// A user's explicitly selected active organization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActiveOrganization {
    /// User that selected the organization.
    pub user_id: String,
    /// Selected organization id.
    pub organization_id: String,
    /// Selection time as Unix seconds.
    #[schemars(with = "u32")]
    pub selected_at: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_ordering_and_invitation_policy_are_explicit() {
        assert!(Role::Owner.at_least(Role::Admin));
        assert!(Role::Admin.at_least(Role::Member));
        assert!(!Role::Member.at_least(Role::Admin));

        assert!(Role::Owner.can_invite(Role::Admin));
        assert!(Role::Owner.can_invite(Role::Member));
        assert!(!Role::Owner.can_invite(Role::Owner));
        assert!(Role::Admin.can_invite(Role::Member));
        assert!(!Role::Admin.can_invite(Role::Admin));
        assert!(!Role::Member.can_invite(Role::Member));

        assert!(Role::Owner.can_remove(Role::Owner));
        assert!(Role::Owner.can_remove(Role::Admin));
        assert!(Role::Admin.can_remove(Role::Member));
        assert!(!Role::Admin.can_remove(Role::Admin));
        assert!(!Role::Member.can_remove(Role::Member));
        assert!(Role::Owner.can_change_roles());
        assert!(!Role::Admin.can_change_roles());
        assert!(Role::Owner.can_rename_organization());
        assert!(Role::Admin.can_rename_organization());
        assert!(!Role::Member.can_rename_organization());
        assert!(Role::Owner.can_delete_organization());
        assert!(!Role::Admin.can_delete_organization());
        assert!(Role::Owner.can_transfer_ownership());
        assert!(!Role::Admin.can_transfer_ownership());
    }

    #[test]
    fn invitation_debug_never_contains_the_raw_token() {
        let invitation = Invitation {
            id: "inv-1".to_owned(),
            organization_id: "org-1".to_owned(),
            email: "member@example.com".to_owned(),
            role: Role::Member,
            invited_by: "owner-1".to_owned(),
            created_at: 1,
            expires_at: 2,
            accepted_at: None,
            accepted_by: None,
            revoked_at: None,
        };
        let raw = "raw-invitation-token";
        let new = NewInvitation {
            invitation: invitation.clone(),
            token: raw.to_owned(),
        };
        assert!(!format!("{new:?}").contains(raw));
        let record = InvitationRecord {
            invitation,
            token_hash: "digest".to_owned(),
        };
        assert!(!format!("{record:?}").contains(raw));
    }

    #[test]
    fn invitation_status_helpers_use_exclusive_expiry() {
        let invitation = Invitation {
            id: "inv-1".to_owned(),
            organization_id: "org-1".to_owned(),
            email: "member@example.com".to_owned(),
            role: Role::Member,
            invited_by: "owner-1".to_owned(),
            created_at: 1,
            expires_at: 10,
            accepted_at: None,
            accepted_by: None,
            revoked_at: None,
        };
        assert!(invitation.is_pending(9));
        assert!(invitation.is_expired(10));
        assert!(!invitation.is_pending(10));
    }
}
