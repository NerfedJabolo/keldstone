//! Pluggable account, token, remember-me, and session-index storage.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::error::{AuthError, AuthResult};
use crate::user::AuthUser;

/// A boxed auth-store future.
pub type AuthStoreFuture<'a, T> = Pin<Box<dyn Future<Output = AuthResult<T>> + Send + 'a>>;

/// One-time token purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenPurpose {
    /// Verify an email address.
    EmailVerification,
    /// Reset a password.
    PasswordReset,
    /// Sign in without a password.
    ///
    /// Email step-up tokens also use this purpose to reuse the existing
    /// single-use storage; they carry the reserved
    /// [`STEP_UP_MAGIC_LINK_TOKEN_PREFIX`](crate::STEP_UP_MAGIC_LINK_TOKEN_PREFIX)
    /// and are only accepted by the step-up service methods and routes.
    MagicLink,
}

impl TokenPurpose {
    /// Stable storage value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EmailVerification => "email_verification",
            Self::PasswordReset => "password_reset",
            Self::MagicLink => "magic_link",
        }
    }

    /// Parse a storage value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "email_verification" => Some(Self::EmailVerification),
            "password_reset" => Some(Self::PasswordReset),
            "magic_link" => Some(Self::MagicLink),
            _ => None,
        }
    }
}

/// A stored one-time token. Only the token hash is persisted.
#[derive(Debug, Clone)]
pub struct AuthToken {
    /// SHA-256 hex hash of the raw token.
    pub token_hash: String,
    /// Owning user id.
    pub user_id: String,
    /// Token purpose.
    pub purpose: TokenPurpose,
    /// Expiry time.
    pub expires_at: SystemTime,
}

/// Application-owned auth persistence.
pub trait AuthStore: Send + Sync + 'static {
    /// Find a user by normalized email.
    fn find_by_email<'a>(&'a self, email: &'a str) -> AuthStoreFuture<'a, Option<AuthUser>>;
    /// Find a user by stable id.
    fn find_by_id<'a>(&'a self, user_id: &'a str) -> AuthStoreFuture<'a, Option<AuthUser>>;
    /// Create a user. Existing emails must return a conflict error.
    fn create_user<'a>(
        &'a self,
        email: &'a str,
        password_hash: Option<&'a str>,
    ) -> AuthStoreFuture<'a, AuthUser>;
    /// Replace a user's password hash.
    fn set_password_hash<'a>(
        &'a self,
        user_id: &'a str,
        password_hash: &'a str,
    ) -> AuthStoreFuture<'a, ()>;
    /// Mark an email as verified.
    fn mark_email_verified<'a>(&'a self, user_id: &'a str) -> AuthStoreFuture<'a, ()>;
    /// Find the user id linked to an external provider subject.
    fn find_external_identity<'a>(
        &'a self,
        provider: &'a str,
        subject: &'a str,
    ) -> AuthStoreFuture<'a, Option<String>>;
    /// Link an external provider subject to a user.
    fn link_external_identity<'a>(
        &'a self,
        provider: &'a str,
        subject: &'a str,
        user_id: &'a str,
    ) -> AuthStoreFuture<'a, ()>;
    /// Persist a one-time token.
    fn store_token<'a>(&'a self, token: AuthToken) -> AuthStoreFuture<'a, ()>;
    /// Consume a matching, unexpired token and return its user id.
    fn consume_token<'a>(
        &'a self,
        token_hash: &'a str,
        purpose: TokenPurpose,
        now: SystemTime,
    ) -> AuthStoreFuture<'a, Option<String>>;
    /// Persist a remember-me token hash.
    fn store_remember<'a>(
        &'a self,
        token_hash: &'a str,
        user_id: &'a str,
        expires_at: SystemTime,
    ) -> AuthStoreFuture<'a, ()>;
    /// Consume a valid remember-me token and return its user id.
    fn consume_remember<'a>(
        &'a self,
        token_hash: &'a str,
        now: SystemTime,
    ) -> AuthStoreFuture<'a, Option<String>>;
    /// Revoke one remember-me token.
    fn revoke_remember<'a>(&'a self, token_hash: &'a str) -> AuthStoreFuture<'a, ()>;
    /// Revoke every remember-me token for a user.
    fn revoke_remember_for_user<'a>(&'a self, user_id: &'a str) -> AuthStoreFuture<'a, ()>;
    /// Record an authenticated session id for logout-everywhere.
    fn record_session<'a>(
        &'a self,
        user_id: &'a str,
        session_id: &'a str,
        expires_at: SystemTime,
    ) -> AuthStoreFuture<'a, ()>;
    /// Remove a session-index row.
    fn remove_session<'a>(&'a self, session_id: &'a str) -> AuthStoreFuture<'a, ()>;
    /// List unexpired session ids for a user.
    fn list_sessions<'a>(
        &'a self,
        user_id: &'a str,
        now: SystemTime,
    ) -> AuthStoreFuture<'a, Vec<String>>;
}

/// In-memory auth store for tests and single-process applications.
#[derive(Clone, Default)]
pub struct MemoryAuthStore {
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    users: HashMap<String, AuthUser>,
    email_index: HashMap<String, String>,
    tokens: HashMap<String, AuthToken>,
    remembers: HashMap<String, RememberToken>,
    sessions: HashMap<String, SessionIndex>,
    identities: HashMap<(String, String), String>,
}

struct RememberToken {
    user_id: String,
    expires_at: SystemTime,
}

struct SessionIndex {
    user_id: String,
    expires_at: SystemTime,
}

impl MemoryAuthStore {
    /// Create an empty store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl AuthStore for MemoryAuthStore {
    fn find_by_email<'a>(&'a self, email: &'a str) -> AuthStoreFuture<'a, Option<AuthUser>> {
        Box::pin(async move {
            let state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            Ok(state
                .email_index
                .get(email)
                .and_then(|id| state.users.get(id))
                .cloned())
        })
    }

    fn find_by_id<'a>(&'a self, user_id: &'a str) -> AuthStoreFuture<'a, Option<AuthUser>> {
        Box::pin(async move {
            let state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            Ok(state.users.get(user_id).cloned())
        })
    }

    fn create_user<'a>(
        &'a self,
        email: &'a str,
        password_hash: Option<&'a str>,
    ) -> AuthStoreFuture<'a, AuthUser> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            if state.email_index.contains_key(email) {
                return Err(AuthError::conflict("email is already registered"));
            }
            let user = AuthUser {
                id: uuid::Uuid::new_v4().to_string(),
                email: email.to_owned(),
                email_verified: false,
                password_hash: password_hash.map(str::to_owned),
                roles: Vec::new(),
            };
            state.email_index.insert(email.to_owned(), user.id.clone());
            state.users.insert(user.id.clone(), user.clone());
            Ok(user)
        })
    }

    fn set_password_hash<'a>(
        &'a self,
        user_id: &'a str,
        password_hash: &'a str,
    ) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            let user = state
                .users
                .get_mut(user_id)
                .ok_or_else(AuthError::unauthenticated)?;
            user.password_hash = Some(password_hash.to_owned());
            Ok(())
        })
    }

    fn mark_email_verified<'a>(&'a self, user_id: &'a str) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            let user = state
                .users
                .get_mut(user_id)
                .ok_or_else(AuthError::unauthenticated)?;
            user.email_verified = true;
            Ok(())
        })
    }

    fn find_external_identity<'a>(
        &'a self,
        provider: &'a str,
        subject: &'a str,
    ) -> AuthStoreFuture<'a, Option<String>> {
        Box::pin(async move {
            let state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            Ok(state
                .identities
                .get(&(provider.to_owned(), subject.to_owned()))
                .cloned())
        })
    }

    fn link_external_identity<'a>(
        &'a self,
        provider: &'a str,
        subject: &'a str,
        user_id: &'a str,
    ) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            state.identities.insert(
                (provider.to_owned(), subject.to_owned()),
                user_id.to_owned(),
            );
            Ok(())
        })
    }

    fn store_token<'a>(&'a self, token: AuthToken) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            state.tokens.insert(token.token_hash.clone(), token);
            Ok(())
        })
    }

    fn consume_token<'a>(
        &'a self,
        token_hash: &'a str,
        purpose: TokenPurpose,
        now: SystemTime,
    ) -> AuthStoreFuture<'a, Option<String>> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            let Some(token) = state.tokens.get(token_hash) else {
                return Ok(None);
            };
            if token.purpose != purpose || token.expires_at <= now {
                state.tokens.remove(token_hash);
                return Ok(None);
            }
            let user_id = token.user_id.clone();
            state.tokens.remove(token_hash);
            Ok(Some(user_id))
        })
    }

    fn store_remember<'a>(
        &'a self,
        token_hash: &'a str,
        user_id: &'a str,
        expires_at: SystemTime,
    ) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            state.remembers.insert(
                token_hash.to_owned(),
                RememberToken {
                    user_id: user_id.to_owned(),
                    expires_at,
                },
            );
            Ok(())
        })
    }

    fn consume_remember<'a>(
        &'a self,
        token_hash: &'a str,
        now: SystemTime,
    ) -> AuthStoreFuture<'a, Option<String>> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            let Some(token) = state.remembers.remove(token_hash) else {
                return Ok(None);
            };
            if token.expires_at <= now {
                return Ok(None);
            }
            Ok(Some(token.user_id))
        })
    }

    fn revoke_remember<'a>(&'a self, token_hash: &'a str) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            state.remembers.remove(token_hash);
            Ok(())
        })
    }

    fn revoke_remember_for_user<'a>(&'a self, user_id: &'a str) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            state.remembers.retain(|_, token| token.user_id != user_id);
            Ok(())
        })
    }

    fn record_session<'a>(
        &'a self,
        user_id: &'a str,
        session_id: &'a str,
        expires_at: SystemTime,
    ) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            state.sessions.insert(
                session_id.to_owned(),
                SessionIndex {
                    user_id: user_id.to_owned(),
                    expires_at,
                },
            );
            Ok(())
        })
    }

    fn remove_session<'a>(&'a self, session_id: &'a str) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            state.sessions.remove(session_id);
            Ok(())
        })
    }

    fn list_sessions<'a>(
        &'a self,
        user_id: &'a str,
        now: SystemTime,
    ) -> AuthStoreFuture<'a, Vec<String>> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AuthError::internal("auth store lock poisoned"))?;
            state.sessions.retain(|_, session| session.expires_at > now);
            Ok(state
                .sessions
                .iter()
                .filter(|(_, session)| session.user_id == user_id)
                .map(|(session_id, _)| session_id.clone())
                .collect())
        })
    }
}
