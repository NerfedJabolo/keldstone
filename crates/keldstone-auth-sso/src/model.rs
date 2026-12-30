//! Public connection, pending-login, and login-result models.

use std::fmt;

use keldstone_auth_session::{AuthUser, UserResponse};
use keldstone_orgs::{Membership, Role};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A client secret supplied to connection creation or update APIs.
///
/// The value is redacted from `Debug` and `Display` output. It is never stored
/// directly: [`crate::SsoService`] encrypts it with the caller-provided
/// [`crate::ClientSecretCipher`] before persistence.
#[derive(Clone, PartialEq, Eq)]
pub struct ClientSecret(String);

impl ClientSecret {
    /// Wrap a raw OIDC client secret.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Read the secret for encryption or for a provider exchange.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ClientSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ClientSecret(<redacted>)")
    }
}

impl fmt::Display for ClientSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("<redacted>")
    }
}

/// An encrypted client or pending-login secret as persisted by a store.
///
/// `ciphertext` includes the AES-GCM authentication tag. `nonce` is unique per
/// encryption operation. The associated data that binds the ciphertext is
/// supplied by the service for each context and is not stored here. The raw
/// plaintext is never part of this type, and `Debug` only reports its length.
#[derive(Clone, PartialEq, Eq)]
pub struct EncryptedSsoSecret {
    /// Ciphertext and authentication tag.
    pub ciphertext: Vec<u8>,
    /// 96-bit AES-GCM nonce used for this value.
    pub nonce: [u8; 12],
}

impl fmt::Debug for EncryptedSsoSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "EncryptedSsoSecret(<encrypted; {} bytes>)",
            self.ciphertext.len()
        )
    }
}

/// A public SSO connection record.
///
/// This is the shape returned by every service and admin API. It deliberately
/// has no client-secret field; [`SsoConnection::has_client_secret`] only says
/// whether a secret is configured. Use [`crate::SsoConnectionStore`] when a
/// trusted persistence layer needs the encrypted store record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoConnection {
    /// Stable connection id used in start and callback routes.
    pub id: String,
    /// Organization that owns the connection.
    pub organization_id: String,
    /// Human-readable name shown to administrators and login pages.
    pub display_name: String,
    /// OIDC issuer URL used for discovery.
    pub issuer_url: String,
    /// OIDC client id.
    pub client_id: String,
    /// OIDC redirect URI registered with the provider.
    pub redirect_uri: String,
    /// Requested scopes beyond the always-added `openid` scope.
    pub scopes: Vec<String>,
    /// Email domains allowed to use this connection.
    ///
    /// An empty list disables domain discovery and automatic organization
    /// joins. Logins through that connection still require a provider-verified
    /// email and follow the auth-session registration/linking configuration;
    /// configure domains when the connection should be restricted to specific
    /// verified email domains.
    pub allowed_email_domains: Vec<String>,
    /// Whether a verified email from an allowed domain automatically joins the
    /// owning organization.
    pub auto_join: bool,
    /// Role granted by automatic joining. The owner role is never allowed.
    pub default_role: Role,
    /// Whether new logins may use this connection.
    pub enabled: bool,
    /// Whether an encrypted client secret is configured. The secret itself is
    /// never returned.
    pub has_client_secret: bool,
    /// Creation time as Unix seconds.
    #[schemars(with = "u32")]
    pub created_at: u64,
    /// Last mutation time as Unix seconds.
    #[schemars(with = "u32")]
    pub updated_at: u64,
}

/// Store-level connection record containing the encrypted client secret.
///
/// The record is not serializable. Its `Debug` output redacts the secret, and
/// admin routes return [`SsoConnection`] instead.
#[derive(Clone, PartialEq, Eq)]
pub struct SsoConnectionRecord {
    /// Public connection metadata.
    pub connection: SsoConnection,
    /// Encrypted client secret, when the connection is a confidential client.
    pub client_secret: Option<EncryptedSsoSecret>,
}

impl fmt::Debug for SsoConnectionRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SsoConnectionRecord")
            .field("connection", &self.connection)
            .field(
                "client_secret",
                &self
                    .client_secret
                    .as_ref()
                    .map(|_| "EncryptedSsoSecret(<redacted>)"),
            )
            .finish()
    }
}

/// Input for creating a per-organization OIDC connection.
#[derive(Clone, Debug)]
pub struct NewSsoConnection {
    /// Owning organization id. The caller must be an owner or admin.
    pub organization_id: String,
    /// Human-readable connection name.
    pub display_name: String,
    /// OIDC issuer URL.
    pub issuer_url: String,
    /// OIDC client id.
    pub client_id: String,
    /// Optional client secret for a confidential client.
    pub client_secret: Option<ClientSecret>,
    /// Redirect URI registered with the provider.
    pub redirect_uri: String,
    /// Requested scopes. Empty selects `email` and `profile`; `email` is
    /// required and `openid` is always added by the provider.
    pub scopes: Vec<String>,
    /// Allowed email domains. Normalized to lowercase.
    pub allowed_email_domains: Vec<String>,
    /// Auto-join users with a verified email in an allowed domain.
    pub auto_join: bool,
    /// Role granted by auto-join. Must not be the owner role.
    pub default_role: Role,
    /// Whether the connection is enabled immediately.
    pub enabled: bool,
}

/// Input for updating a connection. Omitted fields keep their current value.
///
/// The `enabled` flag is intentionally not part of updates; use
/// [`crate::SsoService::set_connection_enabled`] or the dedicated enable/disable
/// admin routes.
#[derive(Clone, Debug, Default)]
pub struct UpdateSsoConnection {
    /// Replacement display name.
    pub display_name: Option<String>,
    /// Replacement issuer URL.
    pub issuer_url: Option<String>,
    /// Replacement client id.
    pub client_id: Option<String>,
    /// Replacement client secret. Encrypted before persistence.
    pub client_secret: Option<ClientSecret>,
    /// Remove the configured client secret. Cannot be combined with
    /// `client_secret`.
    pub clear_client_secret: bool,
    /// Replacement redirect URI.
    pub redirect_uri: Option<String>,
    /// Replacement scope list. An empty list selects the defaults.
    pub scopes: Option<Vec<String>>,
    /// Replacement allowed-domain list. An empty list removes all domains.
    pub allowed_email_domains: Option<Vec<String>>,
    /// Replacement auto-join setting.
    pub auto_join: Option<bool>,
    /// Replacement default role.
    pub default_role: Option<Role>,
}

/// A pending login record persisted between the start and callback requests.
///
/// The PKCE verifier and OIDC nonce are stored only inside `sealed`, encrypted
/// by the service's [`crate::ClientSecretCipher`] with associated data bound to
/// the connection and state hash. A store persists this record opaquely.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingSsoLogin {
    /// Connection that started the login.
    pub connection_id: String,
    /// Organization that owns the connection.
    pub organization_id: String,
    /// Encrypted nonce and PKCE verifier.
    pub sealed: EncryptedSsoSecret,
    /// Creation time as Unix seconds.
    pub created_at: u64,
    /// Expiry time as Unix seconds.
    pub expires_at: u64,
}

impl fmt::Debug for PendingSsoLogin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PendingSsoLogin")
            .field("connection_id", &self.connection_id)
            .field("organization_id", &self.organization_id)
            .field("sealed", &self.sealed)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// The result of starting an SSO login.
///
/// Both values participate in the login flow and are redacted from `Debug`
/// output. Send the browser to `authorization_url`; keep `state` in the URL
/// only and never log it.
#[derive(Clone, PartialEq, Eq)]
pub struct SsoStart {
    /// Authorization URL to redirect the browser to.
    pub authorization_url: String,
    /// Opaque one-time state value carried through the provider.
    pub state: String,
}

impl fmt::Debug for SsoStart {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SsoStart")
            .field("authorization_url", &"<redacted>")
            .field("state", &"<redacted>")
            .finish()
    }
}

/// A completed SSO login before session issuance.
#[derive(Debug, Clone)]
pub struct SsoLogin {
    /// Account resolved or provisioned through `keldstone-auth-session`.
    pub user: AuthUser,
    /// Connection that authenticated the user, without its secret.
    pub connection: SsoConnection,
    /// Membership created or found by automatic joining, when enabled.
    pub membership: Option<Membership>,
    /// Whether this login created the organization membership.
    pub provisioned: bool,
}

/// Safe JSON response for a completed SSO callback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoLoginResponse {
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

impl From<&SsoLogin> for SsoLoginResponse {
    fn from(login: &SsoLogin) -> Self {
        Self {
            user: UserResponse::from(&login.user),
            connection_id: login.connection.id.clone(),
            organization_id: login.connection.organization_id.clone(),
            provisioned: login.provisioned,
            role: login.membership.as_ref().map(|membership| membership.role),
        }
    }
}
