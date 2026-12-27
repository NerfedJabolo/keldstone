//! Account and current-user models.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A user record returned by an authentication store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthUser {
    /// Stable user id.
    pub id: String,
    /// Normalized email address.
    pub email: String,
    /// Whether the email address has been verified.
    pub email_verified: bool,
    /// Argon2id PHC hash, when a password is configured.
    pub password_hash: Option<String>,
    /// Application roles copied into the constructed principal.
    pub roles: Vec<String>,
}

/// Public JSON representation of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserResponse {
    /// Stable user id.
    pub id: String,
    /// Email address.
    pub email: String,
    /// Whether the email address is verified.
    pub email_verified: bool,
    /// Application roles.
    pub roles: Vec<String>,
}

impl From<AuthUser> for UserResponse {
    fn from(user: AuthUser) -> Self {
        Self {
            id: user.id,
            email: user.email,
            email_verified: user.email_verified,
            roles: user.roles,
        }
    }
}

impl From<&AuthUser> for UserResponse {
    fn from(user: &AuthUser) -> Self {
        Self {
            id: user.id.clone(),
            email: user.email.clone(),
            email_verified: user.email_verified,
            roles: user.roles.clone(),
        }
    }
}

/// Request-scoped extension inserted by the auth middleware.
#[derive(Debug, Clone)]
pub struct CurrentUser(pub AuthUser);

impl CurrentUser {
    /// Borrow the authenticated user.
    pub fn user(&self) -> &AuthUser {
        &self.0
    }
}
