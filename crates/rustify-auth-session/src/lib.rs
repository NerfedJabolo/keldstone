//! Session-based accounts, email flows, OAuth-ready Principal integration, and
//! remember-me for Rustify.
//!
//! Applications compose `Cookies` (for remember-me), `Sessions`, and
//! [`AuthLayer`] in that order, then mount [`AuthRouter`]. Stores are
//! application-owned; [`MemoryAuthStore`] is provided for tests and
//! single-process use.

mod cookies;
mod error;
mod layer;
mod mail;
mod routes;
mod service;
mod store;
mod user;

pub use error::{AuthError, AuthResult};
pub use layer::AuthLayer;
#[cfg(feature = "mail")]
pub use mail::MailAuthMailer;
pub use mail::{AuthEmail, AuthMailFuture, AuthMailer};
pub use routes::AuthRouter;
pub use service::{AuthConfig, AuthService};
pub use store::{AuthStore, AuthStoreFuture, AuthToken, MemoryAuthStore, TokenPurpose};
pub use user::{AuthUser, CurrentUser, UserResponse};

#[cfg(test)]
mod tests;
