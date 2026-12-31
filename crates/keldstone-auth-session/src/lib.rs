//! Session-based accounts, email flows, OAuth-ready Principal integration,
//! remember-me, account lockout, and step-up authentication for Keldstone.
//!
//! Applications compose `Cookies` (for remember-me), `Sessions`, and
//! [`AuthLayer`] in that order, then mount [`AuthRouter`]. Stores are
//! application-owned; [`MemoryAuthStore`] is provided for tests and
//! single-process use.
//!
//! Two opt-in protections build on the account service:
//!
//! - [`AuthService::with_login_throttle`] adds per-account failure tracking
//!   and temporary lockout. See [`LoginThrottleConfig`],
//!   [`LoginLockoutStore`], and [`MemoryLoginLockoutStore`].
//! - [`AuthService::mark_step_up`], [`AuthService::is_step_up`], and
//!   [`StepUpGuard`] require recent re-authentication on selected routes.
//!   The built-in `POST /auth/step-up` route verifies the current password.
//!   Passwordless accounts can use `POST /auth/step-up/magic-link` and
//!   `POST /auth/step-up/magic-link/consume`, which reuse single-use
//!   magic-link token storage while binding the token to the signed-in user
//!   and requesting session. Step-up tokens carry
//!   [`STEP_UP_MAGIC_LINK_TOKEN_PREFIX`]; the ordinary magic-link consume path
//!   rejects them, and the step-up path rejects ordinary sign-in tokens.
//!
//! The optional `i18n` feature adds `I18nAuthEmailTemplates` and
//! `AuthService::with_i18n` so verification, reset, and magic-link emails can
//! use `keldstone-i18n` catalogs when a `keldstone_i18n::Locale` extension is
//! mounted by locale middleware. Without it, email copy stays English.

mod cookies;
mod error;
mod headers;
#[cfg(feature = "i18n")]
mod i18n;
mod layer;
pub mod lockout;
mod mail;
mod routes;
mod service;
pub mod step_up;
mod store;
mod user;

pub use error::{AuthError, AuthResult};
#[cfg(feature = "i18n")]
pub use i18n::I18nAuthEmailTemplates;
pub use layer::AuthLayer;
pub use lockout::{
    LoginLockoutFuture, LoginLockoutState, LoginLockoutStore, LoginThrottleConfig,
    MemoryLoginLockoutStore, account_key,
};
#[cfg(feature = "mail")]
pub use mail::MailAuthMailer;
pub use mail::{
    AuthEmail, AuthEmailContent, AuthEmailKind, AuthEmailTemplates, AuthMailFuture, AuthMailer,
};
pub use routes::AuthRouter;
pub use service::{AuthConfig, AuthService};
pub use step_up::{
    DEFAULT_STEP_UP_TTL, STEP_UP_MAGIC_LINK_TOKEN_PREFIX, STEP_UP_SESSION_KEY, StepUpConfig,
    StepUpGuard,
};
pub use store::{AuthStore, AuthStoreFuture, AuthToken, MemoryAuthStore, TokenPurpose};
pub use user::{AuthUser, CurrentUser, UserResponse};

#[cfg(test)]
mod tests;
