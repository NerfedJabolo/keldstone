//! Recent re-authentication (step-up) markers for sensitive operations.
//!
//! A step-up marker lives under a private typed key in the existing
//! server-side [`Session`]. The marker contains only the authenticated user id
//! and two timestamps; it never contains an email address, password, token, or
//! other secret. Because the marker is ordinary session data, an application
//! can keep it on an intentional [`Session::regenerate`] (for example after a
//! privilege change) and it disappears when the session is destroyed.
//!
//! Passwordless accounts can use the built-in magic-link step-up flow instead
//! of password re-authentication: `POST /auth/step-up/magic-link` sends a
//! single-use token to the signed-in user's stored email address, and
//! `POST /auth/step-up/magic-link/consume` verifies it and writes the same
//! marker. The pending magic-link token hash is kept under a separate private
//! session key so a link requested in one session cannot be consumed from
//! another session, even for the same user.
//!
//! Sign-in paths clear the marker and any pending step-up link, so neither can
//! carry over to a new session identity. Use
//! [`AuthService::mark_step_up`](crate::AuthService::mark_step_up) after an
//! application-defined re-authentication, let the built-in
//! [`AuthRouter`](crate::AuthRouter) `POST /auth/step-up` route verify the
//! current password, or use the magic-link step-up routes for passwordless
//! accounts.
//!
//! Step-up enforcement is opt-in per route. Attach a [`StepUpGuard`] to only
//! the sensitive routes that need it; nothing is enforced globally.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone::sessions::Session;
use keldstone::{Ctx, Guard, GuardFuture};
use keldstone_clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};

use crate::cookies::SESSION_USER_KEY;
use crate::error::{AuthError, AuthResult};

/// The session key used to store the step-up marker.
///
/// The value is an internal struct with a user id and timestamps. Application
/// code should prefer [`AuthService::mark_step_up`](crate::AuthService::mark_step_up)
/// and [`AuthService::is_step_up`](crate::AuthService::is_step_up).
pub const STEP_UP_SESSION_KEY: &str = "keldstone_auth_step_up";

/// Reserved raw-token prefix for email step-up tokens.
///
/// Step-up tokens continue to use
/// [`TokenPurpose::MagicLink`](crate::TokenPurpose::MagicLink) and the existing
/// single-use token store, but they carry this non-hex prefix. The normal
/// magic-link consume path rejects the prefix, and the step-up consume path
/// requires it, so a token issued for one flow cannot silently authenticate
/// the other flow through the built-in service routes.
pub const STEP_UP_MAGIC_LINK_TOKEN_PREFIX: &str = "stepup_";

/// Private session key binding a pending step-up link to one session.
///
/// The value is only the SHA-256 hash of the issued token. The raw token is
/// never stored in the session.
const STEP_UP_MAGIC_LINK_SESSION_KEY: &str = "keldstone_auth_step_up_magic_link";

/// Default step-up lifetime: ten minutes.
pub const DEFAULT_STEP_UP_TTL: Duration = Duration::from_secs(10 * 60);

const MIN_STEP_UP_TTL: Duration = Duration::from_millis(1);

/// Step-up lifetime configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepUpConfig {
    /// How long a successful re-authentication remains valid.
    ///
    /// The TTL is clamped to at least one millisecond when used.
    pub ttl: Duration,
}

impl Default for StepUpConfig {
    fn default() -> Self {
        Self {
            ttl: DEFAULT_STEP_UP_TTL,
        }
    }
}

impl StepUpConfig {
    /// Create a step-up config with the given lifetime.
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl: ttl.max(MIN_STEP_UP_TTL),
        }
    }

    pub(crate) fn sanitized(self) -> Self {
        Self::new(self.ttl)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct StepUpMarker {
    user_id: String,
    verified_at_unix_ms: u64,
    expires_at_unix_ms: u64,
}

pub(crate) fn mark_session(
    session: &Session,
    user_id: &str,
    config: &StepUpConfig,
    now: SystemTime,
) -> AuthResult<()> {
    let config = config.sanitized();
    let expires_at = now.checked_add(config.ttl).unwrap_or(now);
    let marker = StepUpMarker {
        user_id: user_id.to_owned(),
        verified_at_unix_ms: unix_millis(now),
        expires_at_unix_ms: unix_millis(expires_at),
    };
    session
        .set(STEP_UP_SESSION_KEY, marker)
        .map_err(|_| AuthError::internal("session write failed"))
}

pub(crate) fn session_is_current(
    session: &Session,
    config: &StepUpConfig,
    now: SystemTime,
) -> bool {
    let Some(user_id) = session.get::<String>(SESSION_USER_KEY) else {
        return false;
    };
    let Some(marker) = session.get::<StepUpMarker>(STEP_UP_SESSION_KEY) else {
        return false;
    };
    if marker.user_id != user_id {
        return false;
    }
    let Some(verified_at) = from_unix_millis(marker.verified_at_unix_ms) else {
        return false;
    };
    let Some(expires_at) = from_unix_millis(marker.expires_at_unix_ms) else {
        return false;
    };
    let configured_limit = verified_at
        .checked_add(config.sanitized().ttl)
        .unwrap_or(verified_at);
    now < expires_at && now < configured_limit
}

pub(crate) fn clear_session(session: &Session) {
    session.remove(STEP_UP_SESSION_KEY);
    clear_pending_magic_link(session);
}

pub(crate) fn set_pending_magic_link(session: &Session, token_hash: &str) -> AuthResult<()> {
    session
        .set(STEP_UP_MAGIC_LINK_SESSION_KEY, token_hash)
        .map_err(|_| AuthError::internal("session write failed"))
}

pub(crate) fn pending_magic_link_matches(session: &Session, token_hash: &str) -> bool {
    session
        .get::<String>(STEP_UP_MAGIC_LINK_SESSION_KEY)
        .is_some_and(|pending| pending == token_hash)
}

pub(crate) fn clear_pending_magic_link(session: &Session) {
    session.remove(STEP_UP_MAGIC_LINK_SESSION_KEY);
}

/// A reusable route guard that requires a recent step-up marker.
///
/// Attach the guard only to sensitive routes, for example
/// `app.post("/billing/charge").guard(service.step_up_guard())`.
/// Missing or stale markers are rejected with a safe `403 Forbidden` problem
/// response; a missing session extension is treated as `401 Unauthorized`.
#[derive(Clone)]
pub struct StepUpGuard {
    config: StepUpConfig,
    clock: Arc<dyn Clock>,
}

impl StepUpGuard {
    /// Create a guard using the system clock.
    pub fn new(config: StepUpConfig) -> Self {
        Self {
            config: config.sanitized(),
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Create a guard with an explicit lifetime, using the system clock.
    pub fn with_ttl(ttl: Duration) -> Self {
        Self::new(StepUpConfig::new(ttl))
    }

    /// Replace the clock used for step-up checks.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The configured step-up lifetime.
    pub fn config(&self) -> StepUpConfig {
        self.config
    }

    /// Mark the session's current authenticated user as recently verified.
    ///
    /// Returns `401 Unauthorized` when the session has no authenticated user.
    pub fn mark(&self, session: &Session) -> AuthResult<()> {
        let Some(user_id) = session.get::<String>(SESSION_USER_KEY) else {
            return Err(AuthError::unauthenticated());
        };
        mark_session(session, &user_id, &self.config, self.clock.now())
    }

    /// Check that the session carries a current step-up marker.
    ///
    /// This is the direct handler helper. A missing authenticated user yields
    /// `401 Unauthorized`; a missing, stale, or foreign-user marker yields
    /// `403 Forbidden` from [`AuthError::step_up_required`].
    pub fn require(&self, session: &Session) -> AuthResult<()> {
        if session_is_current(session, &self.config, self.clock.now()) {
            return Ok(());
        }
        if session.get::<String>(SESSION_USER_KEY).is_none() {
            return Err(AuthError::unauthenticated());
        }
        Err(AuthError::step_up_required())
    }
}

impl<C, S> Guard<C, S> for StepUpGuard
where
    C: Send + 'static,
    S: Send + Sync + 'static,
{
    fn check(&self, ctx: Ctx<C, S>) -> GuardFuture<C, S> {
        let denial = match ctx.extensions().get::<Session>() {
            Some(session) => self.require(session).err(),
            None => Some(AuthError::unauthenticated()),
        };
        Box::pin(async move {
            match denial {
                Some(error) => Err(error.problem_details()),
                None => Ok(ctx),
            }
        })
    }
}

fn unix_millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

fn from_unix_millis(millis: u64) -> Option<SystemTime> {
    UNIX_EPOCH.checked_add(Duration::from_millis(millis))
}
