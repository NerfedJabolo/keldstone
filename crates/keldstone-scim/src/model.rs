//! SCIM provisioning models, token metadata, and role-mapping configuration.

use std::collections::BTreeSet;
use std::fmt;

use keldstone_orgs::Role;
use serde::{Deserialize, Serialize};

/// SCIM core User schema URN.
pub const SCIM_USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
/// SCIM core Group schema URN.
pub const SCIM_GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
/// SCIM ListResponse schema URN.
pub const SCIM_LIST_RESPONSE_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
/// SCIM Error schema URN.
pub const SCIM_ERROR_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:Error";
/// SCIM PatchOp schema URN.
pub const SCIM_PATCH_OP_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
/// SCIM ServiceProviderConfig schema URN.
pub const SCIM_SERVICE_PROVIDER_CONFIG_SCHEMA: &str =
    "urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig";
/// SCIM ResourceTypes schema URN.
pub const SCIM_RESOURCE_TYPES_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:ResourceTypes";
/// SCIM Schemas schema URN.
pub const SCIM_SCHEMAS_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Schema";

/// Default maximum number of resources returned by one SCIM list request.
pub const DEFAULT_MAX_RESULTS: usize = 100;
/// Largest maximum page size accepted by [`ScimConfig::with_max_results`].
pub const MAX_MAX_RESULTS: usize = 1_000;

/// A role that SCIM may grant to an organization member.
///
/// The owner role is deliberately not representable: SCIM provisioning can
/// grant `admin` or `member`, but never `owner`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScimProvisioningRole {
    /// An organization administrator.
    Admin,
    /// A standard organization member.
    Member,
}

impl ScimProvisioningRole {
    /// The corresponding organization role.
    pub fn as_role(self) -> Role {
        match self {
            Self::Admin => Role::Admin,
            Self::Member => Role::Member,
        }
    }

    /// Stable lowercase name.
    pub fn as_str(self) -> &'static str {
        self.as_role().as_str()
    }

    /// Higher value means more privileged.
    pub(crate) fn rank(self) -> u8 {
        self.as_role().rank()
    }
}

impl fmt::Display for ScimProvisioningRole {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Explicit mapping from SCIM groups to organization roles.
///
/// A selector matches either a group's stable SCIM id or its display name
/// (case-insensitive). A group that matches both an admin and a member selector
/// grants the more privileged role. The default configuration maps no groups,
/// so group operations never change organization roles until an application
/// opts in explicitly. Owner can never be mapped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScimRoleMapping {
    admin_groups: BTreeSet<String>,
    member_groups: BTreeSet<String>,
}

impl ScimRoleMapping {
    /// Create an empty mapping. SCIM groups do not affect organization roles.
    pub fn new() -> Self {
        Self::default()
    }

    /// Map one group selector (group id or display name) to the admin role.
    pub fn admin_group(mut self, selector: impl Into<String>) -> Self {
        let selector = normalize_selector(&selector.into());
        if !selector.is_empty() {
            self.admin_groups.insert(selector);
        }
        self
    }

    /// Map one group selector (group id or display name) to the member role.
    pub fn member_group(mut self, selector: impl Into<String>) -> Self {
        let selector = normalize_selector(&selector.into());
        if !selector.is_empty() {
            self.member_groups.insert(selector);
        }
        self
    }

    /// Replace the admin group selectors.
    pub fn admin_groups<I, S>(mut self, selectors: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.admin_groups = normalized_selectors(selectors);
        self
    }

    /// Replace the member group selectors.
    pub fn member_groups<I, S>(mut self, selectors: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.member_groups = normalized_selectors(selectors);
        self
    }

    /// Admin group selectors, normalized to lowercase.
    pub fn admin_group_selectors(&self) -> impl Iterator<Item = &str> {
        self.admin_groups.iter().map(String::as_str)
    }

    /// Member group selectors, normalized to lowercase.
    pub fn member_group_selectors(&self) -> impl Iterator<Item = &str> {
        self.member_groups.iter().map(String::as_str)
    }

    /// Whether this mapping is empty.
    pub fn is_empty(&self) -> bool {
        self.admin_groups.is_empty() && self.member_groups.is_empty()
    }

    /// Resolve the role granted by one group, if it is mapped.
    pub fn role_for(&self, group_id: &str, display_name: &str) -> Option<ScimProvisioningRole> {
        let id = normalize_selector(group_id);
        let name = normalize_selector(display_name);
        if self.admin_groups.contains(&id) || self.admin_groups.contains(&name) {
            Some(ScimProvisioningRole::Admin)
        } else if self.member_groups.contains(&id) || self.member_groups.contains(&name) {
            Some(ScimProvisioningRole::Member)
        } else {
            None
        }
    }
}

/// SCIM service configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimConfig {
    role_mapping: ScimRoleMapping,
    default_role: Option<ScimProvisioningRole>,
    verify_emails: bool,
    max_results: usize,
}

impl Default for ScimConfig {
    fn default() -> Self {
        Self {
            role_mapping: ScimRoleMapping::default(),
            default_role: Some(ScimProvisioningRole::Member),
            verify_emails: true,
            max_results: DEFAULT_MAX_RESULTS,
        }
    }
}

impl ScimConfig {
    /// Create the default configuration.
    ///
    /// New active SCIM users become organization members, SCIM-provisioned
    /// email addresses are marked verified, no SCIM group changes roles, and
    /// list responses return at most 100 resources.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the explicit SCIM group to organization role mapping.
    pub fn with_role_mapping(mut self, role_mapping: ScimRoleMapping) -> Self {
        self.role_mapping = role_mapping;
        self
    }

    /// Set the role for active SCIM users that are not in a mapped group.
    ///
    /// `None` disables automatic membership provisioning: a user receives an
    /// organization role only through a mapped group. The owner role is not
    /// representable.
    pub fn with_default_role(mut self, role: Option<ScimProvisioningRole>) -> Self {
        self.default_role = role;
        self
    }

    /// Whether SCIM-provisioned email addresses are marked verified.
    ///
    /// SCIM tokens are issued by organization owners/admins, so provisioning is
    /// treated as a trusted assertion of the address unless the application
    /// disables this setting.
    pub fn with_email_verification(mut self, verify_emails: bool) -> Self {
        self.verify_emails = verify_emails;
        self
    }

    /// Set the maximum page size. Values are clamped to 1-1000.
    pub fn with_max_results(mut self, max_results: usize) -> Self {
        self.max_results = max_results.clamp(1, MAX_MAX_RESULTS);
        self
    }

    /// The configured group role mapping.
    pub fn role_mapping(&self) -> &ScimRoleMapping {
        &self.role_mapping
    }

    /// The fallback role for active users outside mapped groups.
    pub fn default_role(&self) -> Option<ScimProvisioningRole> {
        self.default_role
    }

    /// Whether provisioned email addresses are marked verified.
    pub fn verifies_emails(&self) -> bool {
        self.verify_emails
    }

    /// The effective maximum page size.
    pub fn max_results(&self) -> usize {
        self.max_results
    }
}

/// Public metadata for one SCIM bearer token. Secret material is never part of
/// this type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScimToken {
    /// Public token id used for rotation and revocation.
    pub id: String,
    /// Organization the token is scoped to.
    pub organization_id: String,
    /// Human-readable token name.
    pub name: String,
    /// User id of the organization owner/admin that issued the token.
    pub created_by: String,
    /// Creation time as Unix seconds.
    pub created_at: u64,
    /// Most recent secret rotation time as Unix seconds.
    pub rotated_at: Option<u64>,
    /// Revocation time as Unix seconds.
    pub revoked_at: Option<u64>,
}

impl ScimToken {
    /// Whether the token is revoked.
    pub fn is_revoked(&self) -> bool {
        self.revoked_at.is_some()
    }
}

/// Store record containing a token's secret digest.
///
/// The digest is never exposed in `Debug` or in API metadata.
#[derive(Clone, PartialEq, Eq)]
pub struct ScimTokenRecord {
    /// Public token metadata.
    pub token: ScimToken,
    /// Hex-encoded SHA-256 digest of the raw token secret.
    pub secret_hash: String,
}

impl fmt::Debug for ScimTokenRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScimTokenRecord")
            .field("token", &self.token)
            .field("secret_hash", &"<redacted>")
            .finish()
    }
}

/// A newly issued or rotated SCIM token.
///
/// `raw_token` is returned exactly once. It is redacted by `Debug` and is not
/// included by list endpoints or audit events.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewScimToken {
    /// Public token metadata.
    pub token: ScimToken,
    /// One-time raw bearer token.
    pub raw_token: String,
}

impl fmt::Debug for NewScimToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NewScimToken")
            .field("token", &self.token)
            .field("raw_token", &"<redacted>")
            .finish()
    }
}

/// The authenticated SCIM token principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimPrincipal {
    /// Public token id.
    pub token_id: String,
    /// Organization the token is scoped to.
    pub organization_id: String,
    /// Token name.
    pub name: String,
}

/// A SCIM-provisioned user mapping.
///
/// One organization may have at most one mapping for an auth account. The same
/// auth account may be provisioned independently into other organizations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimUser {
    /// SCIM resource id (stable per organization mapping).
    pub id: String,
    /// Owning organization id.
    pub organization_id: String,
    /// Underlying `keldstone-auth-session` user id.
    pub auth_user_id: String,
    /// SCIM userName exactly as provisioned.
    pub user_name: String,
    /// Normalized primary email address from the auth account.
    pub email: String,
    /// Optional SCIM externalId.
    pub external_id: Option<String>,
    /// Optional SCIM displayName.
    pub display_name: Option<String>,
    /// Optional SCIM name.formatted.
    pub formatted_name: Option<String>,
    /// Optional SCIM name.givenName.
    pub given_name: Option<String>,
    /// Optional SCIM name.familyName.
    pub family_name: Option<String>,
    /// Whether the mapping is active.
    pub active: bool,
    /// The organization role last applied by SCIM, if SCIM manages the role.
    pub managed_role: Option<ScimProvisioningRole>,
    /// Creation time as Unix seconds.
    pub created_at: u64,
    /// Last mutation time as Unix seconds.
    pub updated_at: u64,
}

/// A SCIM-provisioned group and its member SCIM user ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimGroup {
    /// SCIM resource id.
    pub id: String,
    /// Owning organization id.
    pub organization_id: String,
    /// SCIM displayName.
    pub display_name: String,
    /// Optional SCIM externalId.
    pub external_id: Option<String>,
    /// Member SCIM user ids, sorted and deduplicated.
    pub members: Vec<String>,
    /// Creation time as Unix seconds.
    pub created_at: u64,
    /// Last mutation time as Unix seconds.
    pub updated_at: u64,
}

/// SCIM `name` attributes supported by this slice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScimName {
    /// Full formatted name.
    pub formatted: Option<String>,
    /// Given name.
    pub given_name: Option<String>,
    /// Family name.
    pub family_name: Option<String>,
}

/// Create/replace input for a SCIM user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimUserInput {
    /// SCIM userName (required).
    pub user_name: String,
    /// Optional primary email address. When omitted, an email-shaped userName
    /// is used, or the existing account email during a replacement.
    pub email: Option<String>,
    /// Optional SCIM externalId.
    pub external_id: Option<String>,
    /// Optional SCIM displayName.
    pub display_name: Option<String>,
    /// SCIM name components.
    pub name: ScimName,
    /// Whether the account is active.
    pub active: bool,
}

/// Create/replace input for a SCIM group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimGroupInput {
    /// SCIM displayName (required).
    pub display_name: String,
    /// Optional SCIM externalId.
    pub external_id: Option<String>,
    /// Member SCIM user ids.
    pub members: Vec<String>,
}

/// One supported user PATCH operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScimUserPatch {
    /// Set the active flag.
    SetActive(bool),
    /// Set or replace userName.
    SetUserName(String),
    /// Set or clear externalId.
    SetExternalId(Option<String>),
    /// Set or clear displayName.
    SetDisplayName(Option<String>),
    /// Replace the complete name object.
    SetName(ScimName),
    /// Set or clear name.formatted.
    SetFormattedName(Option<String>),
    /// Set or clear name.givenName.
    SetGivenName(Option<String>),
    /// Set or clear name.familyName.
    SetFamilyName(Option<String>),
}

/// One supported group PATCH operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScimGroupPatch {
    /// Set displayName.
    SetDisplayName(String),
    /// Set or clear externalId.
    SetExternalId(Option<String>),
    /// Append members that are not already present.
    AddMembers(Vec<String>),
    /// Remove the listed members.
    RemoveMembers(Vec<String>),
    /// Replace the complete member list.
    ReplaceMembers(Vec<String>),
}

/// A paginated SCIM list response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimList<T> {
    /// Total number of resources matching the filter before pagination.
    pub total_results: usize,
    /// Requested one-based start index.
    pub start_index: usize,
    /// Number of resources in this page.
    pub items_per_page: usize,
    /// Resources in this page.
    pub resources: Vec<T>,
}

fn normalize_selector(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn normalized_selectors<I, S>(selectors: I) -> BTreeSet<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    selectors
        .into_iter()
        .map(Into::into)
        .map(|selector| normalize_selector(&selector))
        .filter(|selector| !selector.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_mapping_matches_ids_and_names_case_insensitively() {
        let mapping = ScimRoleMapping::new()
            .admin_group("Admins")
            .member_group("group-id-1");
        assert_eq!(
            mapping.role_for("other", "ADMINS"),
            Some(ScimProvisioningRole::Admin)
        );
        assert_eq!(
            mapping.role_for("GROUP-ID-1", "Other"),
            Some(ScimProvisioningRole::Member)
        );
        assert_eq!(mapping.role_for("other", "Other"), None);
    }

    #[test]
    fn token_and_new_token_debug_output_never_contains_secrets() {
        let token = ScimToken {
            id: "token-1".to_owned(),
            organization_id: "org-1".to_owned(),
            name: "IdP".to_owned(),
            created_by: "owner-1".to_owned(),
            created_at: 1,
            rotated_at: None,
            revoked_at: None,
        };
        let record = ScimTokenRecord {
            token: token.clone(),
            secret_hash: "secret-hash".to_owned(),
        };
        let new = NewScimToken {
            token,
            raw_token: "raw-secret".to_owned(),
        };
        assert!(!format!("{record:?}").contains("secret-hash"));
        assert!(!format!("{new:?}").contains("raw-secret"));
    }
}
