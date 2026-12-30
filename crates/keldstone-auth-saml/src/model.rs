//! Public SAML connection, pending-login, and login-result models.

use std::fmt;

use keldstone_auth_session::{AuthUser, UserResponse};
use keldstone_orgs::{Membership, Role};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A public SAML connection record.
///
/// This is the shape returned by every service and admin API. The trusted IdP
/// metadata XML is stored separately in [`SamlConnectionRecord`] and is not
/// serialized or returned here. The `idp_entity_id` and `idp_sso_url` fields are
/// derived from that metadata when a connection is created or its metadata is
/// replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SamlConnection {
    /// Stable connection id used in start, ACS, and metadata routes.
    pub id: String,
    /// Organization that owns the connection.
    pub organization_id: String,
    /// Human-readable name shown to administrators.
    pub display_name: String,
    /// IdP `entityID` derived from the validated IdP metadata.
    pub idp_entity_id: String,
    /// IdP HTTP-Redirect `SingleSignOnService` URL derived from metadata.
    pub idp_sso_url: String,
    /// Service provider `entityID` used as the assertion audience.
    pub sp_entity_id: String,
    /// Assertion Consumer Service URL registered with the IdP.
    pub acs_url: String,
    /// Email domains allowed to use this connection.
    ///
    /// An empty list performs no domain restriction. Email addresses are still
    /// required to come from the configured assertion attribute and are
    /// resolved through the auth-session registration/linking policy.
    pub allowed_email_domains: Vec<String>,
    /// Whether a verified email in an allowed domain automatically joins the
    /// owning organization.
    pub auto_join: bool,
    /// Role granted by automatic joining. The owner role is never allowed.
    pub default_role: Role,
    /// Signed assertion attribute that carries the email address.
    pub email_attribute: String,
    /// Optional requested `NameIDPolicy/@Format` URI.
    ///
    /// When configured, responses whose subject `NameID` format does not match
    /// are rejected in addition to samael's signature and protocol checks.
    pub name_id_format: Option<String>,
    /// Whether new logins may use this connection.
    pub enabled: bool,
    /// Creation time as Unix seconds.
    #[schemars(with = "u32")]
    pub created_at: u64,
    /// Last mutation time as Unix seconds.
    #[schemars(with = "u32")]
    pub updated_at: u64,
}

/// Store-level connection record containing the validated IdP metadata XML.
///
/// The record is not serializable and its `Debug` output reports only the
/// metadata length. Admin routes return [`SamlConnection`] instead and never
/// expose the stored XML through this crate's API.
#[derive(Clone, PartialEq, Eq)]
pub struct SamlConnectionRecord {
    /// Public connection metadata.
    pub connection: SamlConnection,
    /// Validated IdP `EntityDescriptor` XML stored verbatim.
    pub idp_metadata_xml: String,
}

impl fmt::Debug for SamlConnectionRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SamlConnectionRecord")
            .field("connection", &self.connection)
            .field(
                "idp_metadata_xml",
                &format_args!("<metadata; {} bytes>", self.idp_metadata_xml.len()),
            )
            .finish()
    }
}

/// Input for creating a per-organization SAML connection.
///
/// [`crate::SamlService::create_connection`] generates a UUID v4 connection id.
/// Because the ACS route contains the connection id, applications that need to
/// embed it in `acs_url` can preassign an id with
/// [`crate::SamlService::create_connection_with_id`].
#[derive(Clone)]
pub struct NewSamlConnection {
    /// Owning organization id. The caller must be an owner or admin.
    pub organization_id: String,
    /// Human-readable connection name.
    pub display_name: String,
    /// IdP `EntityDescriptor` metadata XML. Parsed, validated, and stored.
    pub idp_metadata_xml: String,
    /// Service provider `entityID`.
    pub sp_entity_id: String,
    /// Assertion Consumer Service URL. This must match the deployed ACS route.
    pub acs_url: String,
    /// Allowed email domains. Normalized to lowercase and sorted.
    pub allowed_email_domains: Vec<String>,
    /// Auto-join users with a verified email in an allowed domain.
    pub auto_join: bool,
    /// Role granted by auto-join. Must not be the owner role.
    pub default_role: Role,
    /// Assertion attribute carrying the email address.
    pub email_attribute: String,
    /// Optional requested `NameIDPolicy/@Format` URI.
    pub name_id_format: Option<String>,
    /// Whether the connection is enabled immediately.
    pub enabled: bool,
}

impl fmt::Debug for NewSamlConnection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NewSamlConnection")
            .field("organization_id", &self.organization_id)
            .field("display_name", &self.display_name)
            .field(
                "idp_metadata_xml",
                &format_args!("<metadata; {} bytes>", self.idp_metadata_xml.len()),
            )
            .field("sp_entity_id", &self.sp_entity_id)
            .field("acs_url", &self.acs_url)
            .field("allowed_email_domains", &self.allowed_email_domains)
            .field("auto_join", &self.auto_join)
            .field("default_role", &self.default_role)
            .field("email_attribute", &self.email_attribute)
            .field("name_id_format", &self.name_id_format)
            .field("enabled", &self.enabled)
            .finish()
    }
}

/// Input for updating a connection. Omitted fields keep their current value.
///
/// The `enabled` flag is intentionally not part of updates; use
/// [`crate::SamlService::set_connection_enabled`] or the dedicated enable/disable
/// admin routes. Use `clear_name_id_format` to remove a configured NameID
/// format; it cannot be combined with a new `name_id_format`.
#[derive(Clone, Default)]
pub struct UpdateSamlConnection {
    /// Replacement display name.
    pub display_name: Option<String>,
    /// Replacement IdP metadata XML. Revalidated and re-parsed.
    pub idp_metadata_xml: Option<String>,
    /// Replacement service provider `entityID`.
    pub sp_entity_id: Option<String>,
    /// Replacement Assertion Consumer Service URL.
    pub acs_url: Option<String>,
    /// Replacement allowed-domain list. An empty list removes all domains.
    pub allowed_email_domains: Option<Vec<String>>,
    /// Replacement auto-join setting.
    pub auto_join: Option<bool>,
    /// Replacement default role.
    pub default_role: Option<Role>,
    /// Replacement assertion email attribute name.
    pub email_attribute: Option<String>,
    /// Replacement requested `NameIDPolicy/@Format` URI.
    pub name_id_format: Option<String>,
    /// Remove the configured NameID format. Cannot be combined with
    /// `name_id_format`.
    pub clear_name_id_format: bool,
}

impl fmt::Debug for UpdateSamlConnection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UpdateSamlConnection")
            .field("display_name", &self.display_name)
            .field(
                "idp_metadata_xml",
                &self
                    .idp_metadata_xml
                    .as_ref()
                    .map(|xml| format!("<metadata; {} bytes>", xml.len())),
            )
            .field("sp_entity_id", &self.sp_entity_id)
            .field("acs_url", &self.acs_url)
            .field("allowed_email_domains", &self.allowed_email_domains)
            .field("auto_join", &self.auto_join)
            .field("default_role", &self.default_role)
            .field("email_attribute", &self.email_attribute)
            .field("name_id_format", &self.name_id_format)
            .field("clear_name_id_format", &self.clear_name_id_format)
            .finish()
    }
}

/// A pending login record persisted between the start and ACS requests.
///
/// The store keys this record by the SHA-256 digest of the raw RelayState
/// token. The request id is the samael-generated `AuthnRequest` identifier
/// passed to `ExpectedRequest::One` at the ACS.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingSamlLogin {
    /// Connection that started the login.
    pub connection_id: String,
    /// Organization that owns the connection.
    pub organization_id: String,
    /// SAML `AuthnRequest` identifier the response must answer.
    pub request_id: String,
    /// Creation time as Unix seconds.
    pub created_at: u64,
    /// Expiry time as Unix seconds.
    pub expires_at: u64,
}

impl fmt::Debug for PendingSamlLogin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PendingSamlLogin")
            .field("connection_id", &self.connection_id)
            .field("organization_id", &self.organization_id)
            .field("request_id", &"<redacted>")
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// The result of starting a SAML login.
///
/// Send the browser to `authorization_url`. The URL already contains the
/// HTTP-Redirect `SAMLRequest` and the opaque `RelayState` (which is also
/// returned as `relay_state`). `request_id` is the `AuthnRequest` identifier
/// that the response must answer; it is exposed for tests and custom bindings.
/// All values are redacted from `Debug` output and must not be logged.
#[derive(Clone, PartialEq, Eq)]
pub struct SamlStart {
    /// HTTP-Redirect URL to redirect the browser to.
    pub authorization_url: String,
    /// Opaque one-time state value carried as `RelayState`.
    pub relay_state: String,
    /// `AuthnRequest` identifier expected in `InResponseTo`.
    pub request_id: String,
}

impl fmt::Debug for SamlStart {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SamlStart")
            .field("authorization_url", &"<redacted>")
            .field("relay_state", &"<redacted>")
            .field("request_id", &"<redacted>")
            .finish()
    }
}

/// A completed SAML login before session issuance.
#[derive(Debug, Clone)]
pub struct SamlLogin {
    /// Account resolved or provisioned through `keldstone-auth-session`.
    pub user: AuthUser,
    /// Connection that authenticated the user, without stored metadata.
    pub connection: SamlConnection,
    /// Membership created or found by automatic joining, when enabled.
    pub membership: Option<Membership>,
    /// Whether this login created the organization membership.
    pub provisioned: bool,
}

/// Safe JSON response for a completed SAML ACS callback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SamlLoginResponse {
    /// Public account representation.
    pub user: UserResponse,
    /// Connection id that authenticated the user.
    pub connection_id: String,
    /// Owning organization id.
    pub organization_id: String,
    /// Whether automatic joining created a new membership on this login.
    pub provisioned: bool,
    /// Role of the automatic membership, when one was created or found.
    pub role: Option<Role>,
}

impl From<&SamlLogin> for SamlLoginResponse {
    fn from(login: &SamlLogin) -> Self {
        Self {
            user: UserResponse::from(&login.user),
            connection_id: login.connection.id.clone(),
            organization_id: login.connection.organization_id.clone(),
            provisioned: login.provisioned,
            role: login.membership.as_ref().map(|membership| membership.role),
        }
    }
}
