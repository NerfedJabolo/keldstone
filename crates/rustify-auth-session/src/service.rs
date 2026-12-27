//! Account service: password login, email tokens, remember-me, and sessions.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use rustify::sessions::SessionStore;
use rustify::sessions::Session;
use rustify_auth_password::PasswordHasher;
use sha2::{Digest, Sha256};

use crate::error::{AuthError, AuthResult};
use crate::mail::{AuthEmail, AuthMailer, SharedMailer};
use crate::store::{AuthStore, AuthToken, TokenPurpose};
use crate::user::AuthUser;
use crate::cookies::SESSION_USER_KEY;

/// Authentication service configuration.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    /// Public base URL used in email links (without a trailing slash).
    pub public_url: String,
    /// Whether self-service registration is enabled.
    pub allow_registration: bool,
    /// Whether unverified users are allowed to log in.
    pub require_verified_email: bool,
    /// Whether a new account may be created for a verified external identity.
    pub allow_external_registration: bool,
    /// Whether an existing unlinked verified email may be auto-linked.
    pub auto_link_verified_email: bool,
    /// Minimum password length in bytes.
    pub min_password_len: usize,
    /// Email verification token lifetime.
    pub verify_token_ttl: Duration,
    /// Password reset token lifetime.
    pub reset_token_ttl: Duration,
    /// Magic-link token lifetime.
    pub magic_token_ttl: Duration,
    /// Remember-me token/cookie lifetime.
    pub remember_ttl: Duration,
    /// Session-index lifetime used for logout-everywhere.
    pub session_index_ttl: Duration,
    /// Remember-me cookie name.
    pub remember_cookie_name: String,
    /// Whether cookies use the Secure attribute.
    pub secure_cookies: bool,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            public_url: String::new(),
            allow_registration: true,
            require_verified_email: false,
            allow_external_registration: true,
            auto_link_verified_email: false,
            min_password_len: 8,
            verify_token_ttl: Duration::from_secs(24 * 60 * 60),
            reset_token_ttl: Duration::from_secs(60 * 60),
            magic_token_ttl: Duration::from_secs(15 * 60),
            remember_ttl: Duration::from_secs(30 * 24 * 60 * 60),
            session_index_ttl: Duration::from_secs(30 * 24 * 60 * 60),
            remember_cookie_name: "rustify_remember".to_owned(),
            secure_cookies: true,
        }
    }
}

/// Account, token, remember-me, and session-index service.
pub struct AuthService<B: AuthStore> {
    store: Arc<B>,
    password: PasswordHasher,
    config: AuthConfig,
    mailer: Option<SharedMailer>,
    sessions: Option<Arc<dyn SessionStore>>,
}

impl<B: AuthStore> Clone for AuthService<B> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            password: self.password.clone(),
            config: self.config.clone(),
            mailer: self.mailer.clone(),
            sessions: self.sessions.clone(),
        }
    }
}

impl<B: AuthStore> AuthService<B> {
    /// Create a service using default configuration and Argon2id parameters.
    pub fn new(store: B) -> Self {
        Self {
            store: Arc::new(store),
            password: PasswordHasher::new(),
            config: AuthConfig::default(),
            mailer: None,
            sessions: None,
        }
    }

    /// Replace the service configuration.
    pub fn with_config(mut self, config: AuthConfig) -> Self {
        self.config = config;
        self
    }

    /// Add an authentication email sender.
    pub fn with_mailer(mut self, mailer: impl AuthMailer + 'static) -> Self {
        self.mailer = Some(Arc::new(mailer));
        self
    }

    /// Add the session store used to revoke server-side sessions.
    pub fn with_session_store(mut self, sessions: Arc<dyn SessionStore>) -> Self {
        self.sessions = Some(sessions);
        self
    }

    /// Borrow configuration.
    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    /// Borrow the application store.
    pub fn store(&self) -> &B {
        &self.store
    }

    /// Load a user by id.
    pub async fn load_user(&self, user_id: &str) -> AuthResult<Option<AuthUser>> {
        self.store.find_by_id(user_id).await
    }

    /// Register a password account.
    pub async fn register(&self, email: &str, password: &str) -> AuthResult<AuthUser> {
        if !self.config.allow_registration {
            return Err(AuthError::forbidden("registration is disabled"));
        }
        let email = normalize_email(email)?;
        self.validate_password(password)?;
        if self.store.find_by_email(&email).await?.is_some() {
            return Err(AuthError::conflict("email is already registered"));
        }
        let password_hash = self
            .password
            .hash(password.to_owned())
            .await
            .map_err(|_| AuthError::internal("password hashing failed"))?;
        self.store.create_user(&email, Some(&password_hash)).await
    }

    /// Verify an email/password combination and return the account.
    pub async fn login(&self, email: &str, password: &str) -> AuthResult<AuthUser> {
        let email = normalize_email(email)?;
        let user = self.store.find_by_email(&email).await?;
        let Some(user) = user else {
            return Err(AuthError::invalid_credentials());
        };
        let Some(hash) = user.password_hash.as_deref() else {
            return Err(AuthError::invalid_credentials());
        };
        let verified = self
            .password
            .verify(password.to_owned(), hash.to_owned())
            .await
            .map_err(|_| AuthError::internal("password verification failed"))?;
        if !verified {
            return Err(AuthError::invalid_credentials());
        }
        if self.config.require_verified_email && !user.email_verified {
            return Err(AuthError::forbidden("email verification is required"));
        }
        if self.password.needs_rehash(hash)
            && let Ok(new_hash) = self.password.hash(password.to_owned()).await
        {
            let _ = self.store.set_password_hash(&user.id, &new_hash).await;
        }
        Ok(user)
    }

    /// Resolve an external OAuth/OIDC/passkey identity into an application
    /// account. Existing linked subjects sign in; a verified email may create
    /// a new account; silent linking of an existing unlinked email is disabled
    /// unless explicitly configured.
    pub async fn external_login(
        &self,
        provider: &str,
        subject: &str,
        email: Option<&str>,
        email_verified: bool,
    ) -> AuthResult<AuthUser> {
        if provider.trim().is_empty() || subject.trim().is_empty() {
            return Err(AuthError::invalid_request("external identity is invalid"));
        }
        if let Some(user_id) = self.store.find_external_identity(provider, subject).await? {
            return self
                .store
                .find_by_id(&user_id)
                .await?
                .ok_or_else(AuthError::invalid_credentials);
        }
        let Some(email) = email else {
            return Err(AuthError::forbidden("external identity has no email"));
        };
        let email = normalize_email(email)?;
        if let Some(existing) = self.store.find_by_email(&email).await? {
            if self.config.auto_link_verified_email && email_verified {
                self.store
                    .link_external_identity(provider, subject, &existing.id)
                    .await?;
                return Ok(existing);
            }
            return Err(AuthError::forbidden(
                "external identity is not linked to an existing account",
            ));
        }
        if !self.config.allow_external_registration {
            return Err(AuthError::forbidden("external registration is disabled"));
        }
        if !email_verified {
            return Err(AuthError::forbidden("external email is not verified"));
        }
        let user = self.store.create_user(&email, None).await?;
        self.store.mark_email_verified(&user.id).await?;
        self.store
            .link_external_identity(provider, subject, &user.id)
            .await?;
        self.store
            .find_by_id(&user.id)
            .await?
            .ok_or_else(|| AuthError::internal("created account could not be loaded"))
    }

    /// Request an email-verification token. Returns the raw token for callers
    /// that manage delivery themselves.
    pub async fn request_email_verification(&self, email: &str) -> AuthResult<Option<String>> {
        let email = normalize_email(email)?;
        let Some(user) = self.store.find_by_email(&email).await? else {
            return Ok(None);
        };
        if user.email_verified {
            return Ok(None);
        }
        let (raw, token) = self.issue_token(
            &user.id,
            TokenPurpose::EmailVerification,
            self.config.verify_token_ttl,
        )?;
        self.store.store_token(token).await?;
        self.send_mail(
            &user.email,
            "Verify your email",
            format!(
                "Open {}/auth/verify-email?token={raw} to verify this address.",
                self.config.public_url.trim_end_matches('/')
            ),
        )
        .await;
        Ok(Some(raw))
    }

    /// Consume an email-verification token.
    pub async fn verify_email(&self, token: &str) -> AuthResult<AuthUser> {
        let user_id = self
            .store
            .consume_token(
                &hash_token(token),
                TokenPurpose::EmailVerification,
                SystemTime::now(),
            )
            .await?
            .ok_or_else(|| {
                AuthError::invalid_request("verification token is invalid or expired")
            })?;
        self.store.mark_email_verified(&user_id).await?;
        self.store
            .find_by_id(&user_id)
            .await?
            .ok_or_else(AuthError::invalid_credentials)
    }

    /// Request a password-reset token, returning the raw token.
    pub async fn request_password_reset(&self, email: &str) -> AuthResult<Option<String>> {
        let email = normalize_email(email)?;
        let Some(user) = self.store.find_by_email(&email).await? else {
            return Ok(None);
        };
        let (raw, token) = self.issue_token(
            &user.id,
            TokenPurpose::PasswordReset,
            self.config.reset_token_ttl,
        )?;
        self.store.store_token(token).await?;
        self.send_mail(
            &user.email,
            "Reset your password",
            format!(
                "Open {}/auth/password/reset?token={raw} to reset this password.",
                self.config.public_url.trim_end_matches('/')
            ),
        )
        .await;
        Ok(Some(raw))
    }

    /// Consume a password-reset token, set the new password, and revoke all
    /// sessions and remember-me tokens for the account.
    pub async fn reset_password(&self, token: &str, new_password: &str) -> AuthResult<()> {
        self.validate_password(new_password)?;
        let user_id = self
            .store
            .consume_token(
                &hash_token(token),
                TokenPurpose::PasswordReset,
                SystemTime::now(),
            )
            .await?
            .ok_or_else(|| AuthError::invalid_request("reset token is invalid or expired"))?;
        let hash = self
            .password
            .hash(new_password.to_owned())
            .await
            .map_err(|_| AuthError::internal("password hashing failed"))?;
        self.store.set_password_hash(&user_id, &hash).await?;
        self.revoke_all_sessions(&user_id).await
    }

    /// Request a magic-link token, returning the raw token.
    pub async fn request_magic_link(&self, email: &str) -> AuthResult<Option<String>> {
        let email = normalize_email(email)?;
        let Some(user) = self.store.find_by_email(&email).await? else {
            return Ok(None);
        };
        let (raw, token) = self.issue_token(
            &user.id,
            TokenPurpose::MagicLink,
            self.config.magic_token_ttl,
        )?;
        self.store.store_token(token).await?;
        self.send_mail(
            &user.email,
            "Your sign-in link",
            format!(
                "Open {}/auth/magic-link?token={raw} to sign in.",
                self.config.public_url.trim_end_matches('/')
            ),
        )
        .await;
        Ok(Some(raw))
    }

    /// Consume a magic-link token and return the account.
    pub async fn consume_magic_link(&self, token: &str) -> AuthResult<AuthUser> {
        let user_id = self
            .store
            .consume_token(
                &hash_token(token),
                TokenPurpose::MagicLink,
                SystemTime::now(),
            )
            .await?
            .ok_or_else(|| AuthError::invalid_request("sign-in link is invalid or expired"))?;
        self.store
            .find_by_id(&user_id)
            .await?
            .ok_or_else(AuthError::invalid_credentials)
    }

    /// Issue and store a rotated remember-me token.
    pub async fn issue_remember(&self, user_id: &str) -> AuthResult<String> {
        let raw = new_raw_token();
        let expires_at = SystemTime::now()
            .checked_add(self.config.remember_ttl)
            .unwrap_or(SystemTime::now());
        self.store
            .store_remember(&hash_token(&raw), user_id, expires_at)
            .await?;
        Ok(raw)
    }

    /// Consume a remember-me token and return the account.
    pub async fn consume_remember(&self, token: &str) -> AuthResult<Option<AuthUser>> {
        let Some(user_id) = self
            .store
            .consume_remember(&hash_token(token), SystemTime::now())
            .await?
        else {
            return Ok(None);
        };
        self.store.find_by_id(&user_id).await
    }

    /// Revoke one remember-me token.
    pub async fn revoke_remember(&self, token: &str) -> AuthResult<()> {
        self.store.revoke_remember(&hash_token(token)).await
    }

    /// Record a session id for current-user/logout-everywhere tracking.
    pub async fn record_session(&self, user_id: &str, session_id: &str) -> AuthResult<()> {
        let expires_at = SystemTime::now()
            .checked_add(self.config.session_index_ttl)
            .unwrap_or(SystemTime::now());
        self.store
            .record_session(user_id, session_id, expires_at)
            .await
    }

    /// Rotate the session and store the authenticated user for an external
    /// login flow.
    pub async fn sign_in_session(&self, session: &Session, user: &AuthUser) -> AuthResult<()> {
        session.regenerate();
        session
            .set(SESSION_USER_KEY, &user.id)
            .map_err(|_| AuthError::internal("session write failed"))?;
        self.record_session(&user.id, &session.id()).await
    }

    /// Revoke one session, including deleting its server-side record.
    pub async fn revoke_session(&self, session_id: &str) -> AuthResult<()> {
        self.store.remove_session(session_id).await?;
        if let Some(sessions) = &self.sessions {
            let _ = sessions.delete(session_id).await;
        }
        Ok(())
    }

    /// Revoke every tracked session and remember-me token for a user.
    pub async fn revoke_all_sessions(&self, user_id: &str) -> AuthResult<()> {
        let sessions = self.store.list_sessions(user_id, SystemTime::now()).await?;
        for session_id in sessions {
            self.store.remove_session(&session_id).await?;
            if let Some(session_store) = &self.sessions {
                let _ = session_store.delete(&session_id).await;
            }
        }
        self.store.revoke_remember_for_user(user_id).await?;
        Ok(())
    }

    fn validate_password(&self, password: &str) -> AuthResult<()> {
        if password.len() < self.config.min_password_len || password.len() > 1024 {
            return Err(AuthError::invalid_request(
                "password does not meet the configured length requirements",
            ));
        }
        Ok(())
    }

    fn issue_token(
        &self,
        user_id: &str,
        purpose: TokenPurpose,
        ttl: Duration,
    ) -> AuthResult<(String, AuthToken)> {
        let raw = new_raw_token();
        Ok((
            raw.clone(),
            AuthToken {
                token_hash: hash_token(&raw),
                user_id: user_id.to_owned(),
                purpose,
                expires_at: SystemTime::now()
                    .checked_add(ttl)
                    .unwrap_or(SystemTime::now()),
            },
        ))
    }

    async fn send_mail(&self, to: &str, subject: &str, text: String) {
        let Some(mailer) = &self.mailer else {
            return;
        };
        if mailer
            .send(AuthEmail {
                to: to.to_owned(),
                subject: subject.to_owned(),
                text,
            })
            .await
            .is_err()
        {
            tracing::warn!("authentication email delivery failed");
        }
    }
}

fn normalize_email(email: &str) -> AuthResult<String> {
    let email = email.trim().to_ascii_lowercase();
    if email.is_empty()
        || email.len() > 320
        || !email.contains('@')
        || email
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(AuthError::invalid_request("email address is invalid"));
    }
    Ok(email)
}

fn new_raw_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

pub(crate) fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut output = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}
