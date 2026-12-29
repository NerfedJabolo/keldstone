//! Account service: password login, email tokens, remember-me, and sessions.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use keldstone::sessions::Session;
use keldstone::sessions::SessionStore;
use keldstone_auth_password::PasswordHasher;
use keldstone_clock::{Clock, SystemClock};
use sha2::{Digest, Sha256};

use crate::cookies::SESSION_USER_KEY;
use crate::error::{AuthError, AuthResult};
use crate::lockout::{self, LoginLockoutStore, LoginThrottleConfig};
use crate::mail::{
    AuthEmail, AuthEmailKind, AuthEmailTemplates, AuthMailer, SharedEmailTemplates, SharedMailer,
    default_email, text_to_html,
};
use crate::step_up::{self, StepUpConfig, StepUpGuard};
use crate::store::{AuthStore, AuthToken, TokenPurpose};
use crate::user::AuthUser;
#[cfg(feature = "audit")]
use keldstone_audit::{AuditActor, AuditEvent, AuditLog, AuditOutcome, AuditSink};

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
    ///
    /// This also bounds step-up magic-link tokens requested by authenticated
    /// users; the two flows share the same single-use token mechanics.
    pub magic_token_ttl: Duration,
    /// Remember-me token/cookie lifetime.
    pub remember_ttl: Duration,
    /// Session-index lifetime used for logout-everywhere.
    pub session_index_ttl: Duration,
    /// Remember-me cookie name.
    pub remember_cookie_name: String,
    /// Whether cookies use the Secure attribute.
    pub secure_cookies: bool,
    /// How long a recent step-up re-authentication remains valid.
    pub step_up_ttl: Duration,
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
            remember_cookie_name: "keldstone_remember".to_owned(),
            secure_cookies: true,
            step_up_ttl: crate::step_up::DEFAULT_STEP_UP_TTL,
        }
    }
}

/// Account, token, remember-me, and session-index service.
pub struct AuthService<B: AuthStore> {
    store: Arc<B>,
    password: PasswordHasher,
    config: AuthConfig,
    mailer: Option<SharedMailer>,
    email_templates: Option<SharedEmailTemplates>,
    sessions: Option<Arc<dyn SessionStore>>,
    clock: Arc<dyn Clock>,
    login_throttle: Option<Arc<dyn LoginLockoutStore>>,
    login_throttle_config: LoginThrottleConfig,
    #[cfg(feature = "audit")]
    audit: Option<AuditLog>,
}

impl<B: AuthStore> Clone for AuthService<B> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            password: self.password.clone(),
            config: self.config.clone(),
            mailer: self.mailer.clone(),
            email_templates: self.email_templates.clone(),
            sessions: self.sessions.clone(),
            clock: Arc::clone(&self.clock),
            login_throttle: self.login_throttle.clone(),
            login_throttle_config: self.login_throttle_config,
            #[cfg(feature = "audit")]
            audit: self.audit.clone(),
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
            email_templates: None,
            sessions: None,
            clock: Arc::new(SystemClock::new()),
            login_throttle: None,
            login_throttle_config: LoginThrottleConfig::default(),
            #[cfg(feature = "audit")]
            audit: None,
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

    /// Add custom authentication email subject/body templates.
    ///
    /// The built-in renderer keeps the historical English copy. Templates are
    /// only consulted when an email is actually sent; token issuance and return
    /// values are unchanged.
    pub fn with_email_templates(mut self, templates: impl AuthEmailTemplates + 'static) -> Self {
        self.email_templates = Some(Arc::new(templates));
        self
    }

    /// Install catalog-backed authentication email templates.
    ///
    /// Requires the `i18n` feature. The built-in email routes pass the
    /// negotiated `keldstone_i18n::Locale` request extension when middleware
    /// inserted one; without a locale the catalog default locale is used. When
    /// no catalog is installed the historical English copy remains unchanged.
    #[cfg(feature = "i18n")]
    pub fn with_i18n(mut self, catalog: impl Into<Arc<keldstone_i18n::Catalog>>) -> Self {
        self.email_templates = Some(Arc::new(crate::i18n::I18nAuthEmailTemplates::new(catalog)));
        self
    }

    /// Add the session store used to revoke server-side sessions.
    pub fn with_session_store(mut self, sessions: Arc<dyn SessionStore>) -> Self {
        self.sessions = Some(sessions);
        self
    }

    /// Replace the clock used for token/session/remember expiry.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Enable per-account login throttling and lockout.
    ///
    /// The store receives opaque [`account_key`](crate::account_key) values
    /// derived from normalized email addresses, never raw emails or passwords.
    /// Configuration values are clamped to safe bounds; see
    /// [`LoginThrottleConfig`](crate::LoginThrottleConfig). An opt-in lockout
    /// store keeps the existing [`AuthStore`] trait and schema unchanged.
    pub fn with_login_throttle(
        mut self,
        store: impl LoginLockoutStore + 'static,
        config: LoginThrottleConfig,
    ) -> Self {
        self.login_throttle = Some(Arc::new(store));
        self.login_throttle_config = config.bounded();
        self
    }

    /// Add an optional audit sink for safe auth lifecycle events.
    #[cfg(feature = "audit")]
    pub fn with_audit(mut self, sink: impl AuditSink + 'static) -> Self {
        self.audit = Some(AuditLog::new(sink));
        self
    }

    #[cfg(feature = "audit")]
    async fn audit(&self, actor: AuditActor, action: &str, outcome: AuditOutcome) {
        if let Some(audit) = &self.audit {
            audit.record(AuditEvent::new(actor, action, outcome)).await;
        }
    }

    /// Borrow configuration.
    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    /// Borrow the application store.
    pub fn store(&self) -> &B {
        &self.store
    }

    /// Borrow the effective login-throttle policy.
    ///
    /// Returns the default policy when no throttle store is configured.
    pub fn login_throttle_config(&self) -> &LoginThrottleConfig {
        &self.login_throttle_config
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
        let user = self.store.create_user(&email, Some(&password_hash)).await?;
        // Failed logins against the address before registration could have
        // left a pre-lockout behind. Ownership is now proven, so start clean.
        let throttle_key = self.login_throttle_key(&email);
        self.clear_login_failures(throttle_key.as_deref()).await;
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::User(user.id.clone()),
            "auth.register",
            AuditOutcome::Success,
        )
        .await;
        Ok(user)
    }

    /// Verify an email/password combination and return the account.
    ///
    /// When login throttling is configured, an active lock is checked before
    /// password verification. Invalid credentials record a failure for the
    /// normalized email, including when no account exists, and a valid
    /// password clears the failure state. Locked and unknown accounts receive
    /// the same generic `429 Too Many Requests` problem with a `Retry-After`
    /// header, so the response does not reveal whether an account exists.
    pub async fn login(&self, email: &str, password: &str) -> AuthResult<AuthUser> {
        let email = normalize_email(email)?;
        let throttle_key = self.login_throttle_key(&email);
        if let Some(key) = throttle_key.as_deref() {
            self.check_login_lockout(key).await?;
        }
        let user = self.store.find_by_email(&email).await?;
        let Some(user) = user else {
            self.spend_password_verification(password).await;
            self.record_login_failure(throttle_key.as_deref()).await?;
            #[cfg(feature = "audit")]
            self.audit(AuditActor::Anonymous, "auth.login", AuditOutcome::Denied)
                .await;
            return Err(AuthError::invalid_credentials());
        };
        let Some(hash) = user.password_hash.as_deref() else {
            self.spend_password_verification(password).await;
            self.record_login_failure(throttle_key.as_deref()).await?;
            #[cfg(feature = "audit")]
            self.audit(AuditActor::Anonymous, "auth.login", AuditOutcome::Denied)
                .await;
            return Err(AuthError::invalid_credentials());
        };
        let verified = self
            .password
            .verify(password.to_owned(), hash.to_owned())
            .await
            .map_err(|_| AuthError::internal("password verification failed"))?;
        if !verified {
            self.record_login_failure(throttle_key.as_deref()).await?;
            #[cfg(feature = "audit")]
            self.audit(AuditActor::Anonymous, "auth.login", AuditOutcome::Denied)
                .await;
            return Err(AuthError::invalid_credentials());
        }
        // The password is correct; clear throttling even if a later policy
        // check (such as email verification) still denies this login.
        self.clear_login_failures(throttle_key.as_deref()).await;
        if self.config.require_verified_email && !user.email_verified {
            #[cfg(feature = "audit")]
            self.audit(
                AuditActor::User(user.id.clone()),
                "auth.login",
                AuditOutcome::Denied,
            )
            .await;
            return Err(AuthError::forbidden("email verification is required"));
        }
        if self.password.needs_rehash(hash)
            && let Ok(new_hash) = self.password.hash(password.to_owned()).await
        {
            let _ = self.store.set_password_hash(&user.id, &new_hash).await;
        }
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::User(user.id.clone()),
            "auth.login",
            AuditOutcome::Success,
        )
        .await;
        Ok(user)
    }

    fn login_throttle_key(&self, normalized_email: &str) -> Option<String> {
        self.login_throttle
            .as_ref()
            .map(|_| lockout::account_key(normalized_email))
    }

    async fn check_login_lockout(&self, account_key: &str) -> AuthResult<()> {
        let Some(store) = &self.login_throttle else {
            return Ok(());
        };
        let now = self.clock.now();
        let loaded = store.load(account_key).await?;
        let had_state = loaded.is_some();
        let current = loaded.and_then(|state| {
            lockout::state_is_live(&state, now, &self.login_throttle_config).then_some(state)
        });
        if had_state && current.is_none() && store.clear(account_key).await.is_err() {
            tracing::warn!("could not clear expired login lockout state");
        }
        if let Some(until) = current.and_then(|state| state.locked_until) {
            let retry_after = until.duration_since(now).unwrap_or(Duration::from_secs(1));
            #[cfg(feature = "audit")]
            self.audit(
                AuditActor::Anonymous,
                "auth.login.locked",
                AuditOutcome::Denied,
            )
            .await;
            return Err(AuthError::too_many_requests(
                "too many failed sign-in attempts; try again later",
                retry_after,
            ));
        }
        Ok(())
    }

    async fn record_login_failure(&self, account_key: Option<&str>) -> AuthResult<()> {
        let (Some(store), Some(account_key)) = (&self.login_throttle, account_key) else {
            return Ok(());
        };
        let now = self.clock.now();
        let loaded = store.load(account_key).await?;
        let current = loaded.and_then(|state| {
            lockout::state_is_live(&state, now, &self.login_throttle_config).then_some(state)
        });
        let was_locked = current.is_some_and(|state| state.locked_until.is_some());
        let next = lockout::next_failure_state(current, now, &self.login_throttle_config);
        let newly_locked = !was_locked && next.locked_until.is_some_and(|until| until > now);
        store.save(account_key, next).await?;
        #[cfg(feature = "audit")]
        if newly_locked {
            self.audit(
                AuditActor::Anonymous,
                "auth.login.lockout",
                AuditOutcome::Denied,
            )
            .await;
        }
        #[cfg(not(feature = "audit"))]
        let _ = newly_locked;
        Ok(())
    }

    async fn clear_login_failures(&self, account_key: Option<&str>) {
        let (Some(store), Some(account_key)) = (&self.login_throttle, account_key) else {
            return;
        };
        if store.clear(account_key).await.is_err() {
            tracing::warn!("could not clear login lockout state");
        }
    }

    async fn spend_password_verification(&self, password: &str) {
        if let Some(hash) = dummy_password_hash() {
            let _ = self
                .password
                .verify(password.to_owned(), hash.to_owned())
                .await;
        }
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
            let user = self
                .store
                .find_by_id(&user_id)
                .await?
                .ok_or_else(AuthError::invalid_credentials)?;
            #[cfg(feature = "audit")]
            self.audit(
                AuditActor::User(user.id.clone()),
                "auth.external_login",
                AuditOutcome::Success,
            )
            .await;
            return Ok(user);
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
                #[cfg(feature = "audit")]
                self.audit(
                    AuditActor::User(existing.id.clone()),
                    "auth.external_login",
                    AuditOutcome::Success,
                )
                .await;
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
        let user = self
            .store
            .find_by_id(&user.id)
            .await?
            .ok_or_else(|| AuthError::internal("created account could not be loaded"))?;
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::User(user.id.clone()),
            "auth.external_login",
            AuditOutcome::Success,
        )
        .await;
        Ok(user)
    }

    /// Request an email-verification token. Returns the raw token for callers
    /// that manage delivery themselves.
    pub async fn request_email_verification(&self, email: &str) -> AuthResult<Option<String>> {
        self.request_email_verification_with_locale(email, None)
            .await
    }

    /// Request an email-verification token and render the email for `locale`.
    ///
    /// `locale` is passed to
    /// [`AuthEmailTemplates`](crate::AuthEmailTemplates). When no templates are
    /// configured the built-in English copy is used.
    pub async fn request_email_verification_with_locale(
        &self,
        email: &str,
        locale: Option<&str>,
    ) -> AuthResult<Option<String>> {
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
        let url = format!(
            "{}/auth/verify-email?token={raw}",
            self.config.public_url.trim_end_matches('/')
        );
        self.send_mail(&user.email, AuthEmailKind::EmailVerification, &url, locale)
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
                self.clock.now(),
            )
            .await?
            .ok_or_else(|| {
                AuthError::invalid_request("verification token is invalid or expired")
            })?;
        self.store.mark_email_verified(&user_id).await?;
        let user = self
            .store
            .find_by_id(&user_id)
            .await?
            .ok_or_else(AuthError::invalid_credentials)?;
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::User(user.id.clone()),
            "auth.email_verify",
            AuditOutcome::Success,
        )
        .await;
        Ok(user)
    }

    /// Request a password-reset token, returning the raw token.
    pub async fn request_password_reset(&self, email: &str) -> AuthResult<Option<String>> {
        self.request_password_reset_with_locale(email, None).await
    }

    /// Request a password-reset token and render the email for `locale`.
    ///
    /// `locale` is passed to
    /// [`AuthEmailTemplates`](crate::AuthEmailTemplates). When no templates are
    /// configured the built-in English copy is used.
    pub async fn request_password_reset_with_locale(
        &self,
        email: &str,
        locale: Option<&str>,
    ) -> AuthResult<Option<String>> {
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
        let url = format!(
            "{}/auth/password/reset?token={raw}",
            self.config.public_url.trim_end_matches('/')
        );
        self.send_mail(&user.email, AuthEmailKind::PasswordReset, &url, locale)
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
                self.clock.now(),
            )
            .await?
            .ok_or_else(|| AuthError::invalid_request("reset token is invalid or expired"))?;
        let hash = self
            .password
            .hash(new_password.to_owned())
            .await
            .map_err(|_| AuthError::internal("password hashing failed"))?;
        self.store.set_password_hash(&user_id, &hash).await?;
        // Password recovery is proof of account ownership; do not leave the
        // account locked out after a successful reset.
        if let Ok(Some(user)) = self.store.find_by_id(&user_id).await {
            let throttle_key = self.login_throttle_key(&user.email);
            self.clear_login_failures(throttle_key.as_deref()).await;
        }
        self.revoke_all_sessions(&user_id).await?;
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::User(user_id),
            "auth.password_reset",
            AuditOutcome::Success,
        )
        .await;
        Ok(())
    }

    /// Request a magic-link token, returning the raw token.
    pub async fn request_magic_link(&self, email: &str) -> AuthResult<Option<String>> {
        self.request_magic_link_with_locale(email, None).await
    }

    /// Request a magic-link token and render the email for `locale`.
    ///
    /// `locale` is passed to
    /// [`AuthEmailTemplates`](crate::AuthEmailTemplates). When no templates are
    /// configured the built-in English copy is used.
    pub async fn request_magic_link_with_locale(
        &self,
        email: &str,
        locale: Option<&str>,
    ) -> AuthResult<Option<String>> {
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
        let url = format!(
            "{}/auth/magic-link?token={raw}",
            self.config.public_url.trim_end_matches('/')
        );
        self.send_mail(&user.email, AuthEmailKind::MagicLink, &url, locale)
            .await;
        Ok(Some(raw))
    }

    /// Consume a magic-link token and return the account.
    pub async fn consume_magic_link(&self, token: &str) -> AuthResult<AuthUser> {
        if token.starts_with(step_up::STEP_UP_MAGIC_LINK_TOKEN_PREFIX) {
            return Err(AuthError::invalid_request(
                "sign-in link is invalid or expired",
            ));
        }
        let user_id = self
            .store
            .consume_token(
                &hash_token(token),
                TokenPurpose::MagicLink,
                self.clock.now(),
            )
            .await?
            .ok_or_else(|| AuthError::invalid_request("sign-in link is invalid or expired"))?;
        let user = self
            .store
            .find_by_id(&user_id)
            .await?
            .ok_or_else(AuthError::invalid_credentials)?;
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::User(user.id.clone()),
            "auth.magic_link",
            AuditOutcome::Success,
        )
        .await;
        Ok(user)
    }

    /// Request a passwordless step-up email for the signed-in user.
    ///
    /// The token is sent to the signed-in user's stored email address; callers
    /// cannot supply a different address. It reuses the existing single-use
    /// magic-link token storage and [`TokenPurpose::MagicLink`] purpose, but
    /// carries the reserved `STEP_UP_MAGIC_LINK_TOKEN_PREFIX` so the built-in
    /// normal sign-in route cannot consume it. The raw token is returned only
    /// for callers that manage delivery themselves, matching
    /// [`AuthService::request_magic_link`]; the HTTP route discards it and
    /// never includes it in a response or log.
    ///
    /// The token is bound to the authenticated session that requested it: a
    /// SHA-256 hash is stored privately in the session and must match when the
    /// link is consumed. New sign-ins, logout, successful consumption, and
    /// [`AuthService::clear_step_up`] remove that binding.
    ///
    /// Returns `401 Unauthorized` when the session has no authenticated user or
    /// the user can no longer be loaded. Otherwise the returned option is
    /// always `Some`, even when no mailer is configured, so callers that
    /// deliver mail themselves keep working.
    pub async fn request_step_up_magic_link(
        &self,
        session: &Session,
    ) -> AuthResult<Option<String>> {
        self.request_step_up_magic_link_with_locale(session, None)
            .await
    }

    /// Request a passwordless step-up email and render the email for `locale`.
    ///
    /// `locale` is passed to [`AuthEmailTemplates`](crate::AuthEmailTemplates).
    /// Step-up mail uses [`AuthEmailKind::MagicLink`] because the public email
    /// kind enum is kept stable for compatibility; the action URL points at
    /// the distinct `/auth/step-up/magic-link` flow, so custom renderers can
    /// use the URL to select step-up-specific copy.
    ///
    /// The behavior and session binding match
    /// [`AuthService::request_step_up_magic_link`].
    pub async fn request_step_up_magic_link_with_locale(
        &self,
        session: &Session,
        locale: Option<&str>,
    ) -> AuthResult<Option<String>> {
        let Some(user_id) = session.get::<String>(SESSION_USER_KEY) else {
            return Err(AuthError::unauthenticated());
        };
        let Some(user) = self.store.find_by_id(&user_id).await? else {
            return Err(AuthError::unauthenticated());
        };
        let (raw, token) = self.issue_token_with_prefix(
            &user.id,
            TokenPurpose::MagicLink,
            self.config.magic_token_ttl,
            step_up::STEP_UP_MAGIC_LINK_TOKEN_PREFIX,
        )?;
        let token_hash = token.token_hash.clone();
        // Bind the pending token to this session before persisting it. If the
        // store write fails, discard the binding so a stale hash cannot block
        // or confuse a later request.
        step_up::set_pending_magic_link(session, &token_hash)?;
        if let Err(error) = self.store.store_token(token).await {
            step_up::clear_pending_magic_link(session);
            return Err(error);
        }
        let url = format!(
            "{}/auth/step-up/magic-link?token={raw}",
            self.config.public_url.trim_end_matches('/')
        );
        self.send_mail(&user.email, AuthEmailKind::MagicLink, &url, locale)
            .await;
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::User(user.id),
            "auth.step_up.magic_link_request",
            AuditOutcome::Success,
        )
        .await;
        Ok(Some(raw))
    }

    /// Consume a passwordless step-up token and mark the session stepped up.
    ///
    /// This backs the built-in `POST /auth/step-up/magic-link/consume` route.
    /// It requires an authenticated session, requires the token to have been
    /// issued to that same session, consumes the stored single-use token, and
    /// rejects a token belonging to a different user with the same safe
    /// invalid-link error as an expired or replayed token. A successful
    /// verification writes the ordinary step-up marker and records safe audit
    /// events; the raw token, email address, and token hash are never included.
    ///
    /// Invalid, expired, replayed, and foreign tokens do not create a step-up
    /// marker. A failed attempt on a token bound to this session clears the
    /// pending binding; a foreign or malformed token leaves the session's own
    /// pending link untouched.
    pub async fn consume_step_up_magic_link(
        &self,
        session: &Session,
        token: &str,
    ) -> AuthResult<()> {
        let Some(session_user_id) = session.get::<String>(SESSION_USER_KEY) else {
            return Err(AuthError::unauthenticated());
        };
        let invalid = || AuthError::invalid_request("step-up link is invalid or expired");
        if !token.starts_with(step_up::STEP_UP_MAGIC_LINK_TOKEN_PREFIX) {
            #[cfg(feature = "audit")]
            self.audit(
                AuditActor::User(session_user_id),
                "auth.step_up",
                AuditOutcome::Denied,
            )
            .await;
            return Err(invalid());
        }
        let token_hash = hash_token(token);
        if !step_up::pending_magic_link_matches(session, &token_hash) {
            #[cfg(feature = "audit")]
            self.audit(
                AuditActor::User(session_user_id),
                "auth.step_up",
                AuditOutcome::Denied,
            )
            .await;
            return Err(invalid());
        }
        let Some(user_id) = self
            .store
            .consume_token(&token_hash, TokenPurpose::MagicLink, self.clock.now())
            .await?
        else {
            step_up::clear_pending_magic_link(session);
            #[cfg(feature = "audit")]
            self.audit(
                AuditActor::User(session_user_id),
                "auth.step_up",
                AuditOutcome::Denied,
            )
            .await;
            return Err(invalid());
        };
        if user_id != session_user_id {
            step_up::clear_pending_magic_link(session);
            #[cfg(feature = "audit")]
            self.audit(
                AuditActor::User(session_user_id),
                "auth.step_up",
                AuditOutcome::Denied,
            )
            .await;
            return Err(invalid());
        }
        step_up::clear_pending_magic_link(session);
        self.mark_step_up(session)?;
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::User(user_id),
            "auth.step_up",
            AuditOutcome::Success,
        )
        .await;
        Ok(())
    }

    /// Issue and store a rotated remember-me token.
    pub async fn issue_remember(&self, user_id: &str) -> AuthResult<String> {
        let raw = new_raw_token();
        let now = self.clock.now();
        let expires_at = now.checked_add(self.config.remember_ttl).unwrap_or(now);
        self.store
            .store_remember(&hash_token(&raw), user_id, expires_at)
            .await?;
        Ok(raw)
    }

    /// Consume a remember-me token and return the account.
    pub async fn consume_remember(&self, token: &str) -> AuthResult<Option<AuthUser>> {
        let Some(user_id) = self
            .store
            .consume_remember(&hash_token(token), self.clock.now())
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
        let now = self.clock.now();
        let expires_at = now
            .checked_add(self.config.session_index_ttl)
            .unwrap_or(now);
        self.store
            .record_session(user_id, session_id, expires_at)
            .await
    }

    /// Rotate the session and store the authenticated user for an external
    /// login flow.
    ///
    /// A sign-in is a new authentication context, so any previous step-up
    /// marker and pending step-up magic link are cleared even though session
    /// rotation otherwise preserves session data.
    pub async fn sign_in_session(&self, session: &Session, user: &AuthUser) -> AuthResult<()> {
        session.regenerate();
        self.clear_step_up(session);
        session
            .set(SESSION_USER_KEY, &user.id)
            .map_err(|_| AuthError::internal("session write failed"))?;
        self.record_session(&user.id, &session.id()).await
    }

    /// Mark the session's authenticated user as having recently
    /// re-authenticated.
    ///
    /// The marker is stored under a private session key and contains only the
    /// user id and expiry timestamps. It returns `401 Unauthorized` when the
    /// session has no signed-in user.
    pub fn mark_step_up(&self, session: &Session) -> AuthResult<()> {
        let Some(user_id) = session.get::<String>(SESSION_USER_KEY) else {
            return Err(AuthError::unauthenticated());
        };
        step_up::mark_session(session, &user_id, &self.step_up_config(), self.clock.now())
    }

    /// Whether the session carries a current step-up marker for its
    /// authenticated user.
    pub fn is_step_up(&self, session: &Session) -> bool {
        step_up::session_is_current(session, &self.step_up_config(), self.clock.now())
    }

    /// Clear any step-up marker and pending step-up magic link from the
    /// session.
    ///
    /// Calling this cancels a link issued by
    /// [`AuthService::request_step_up_magic_link`] for this session even if it
    /// has not expired; the stored token is left to expire but can no longer
    /// be consumed through the step-up flow.
    pub fn clear_step_up(&self, session: &Session) {
        step_up::clear_session(session);
    }

    /// Return an error unless the session recently completed step-up.
    ///
    /// A missing authenticated user yields `401 Unauthorized`; a missing or
    /// stale marker yields `403 Forbidden`.
    pub fn require_step_up(&self, session: &Session) -> AuthResult<()> {
        if self.is_step_up(session) {
            return Ok(());
        }
        if session.get::<String>(SESSION_USER_KEY).is_none() {
            return Err(AuthError::unauthenticated());
        }
        Err(AuthError::step_up_required())
    }

    /// Return a reusable route guard sharing this service's step-up lifetime
    /// and clock.
    pub fn step_up_guard(&self) -> StepUpGuard {
        StepUpGuard::new(self.step_up_config()).with_clock(Arc::clone(&self.clock))
    }

    /// Verify the signed-in user's password again and mark the session as
    /// stepped up.
    ///
    /// This backs the built-in `POST /auth/step-up` route. Invalid passwords
    /// return the same generic error as login, take part in configured login
    /// throttling, and record safe audit events. A successful re-authentication
    /// clears failure state and writes the step-up marker.
    pub async fn step_up(&self, session: &Session, password: &str) -> AuthResult<()> {
        let Some(user_id) = session.get::<String>(SESSION_USER_KEY) else {
            return Err(AuthError::unauthenticated());
        };
        let Some(user) = self.store.find_by_id(&user_id).await? else {
            return Err(AuthError::unauthenticated());
        };
        let throttle_key = self.login_throttle_key(&user.email);
        if let Some(key) = throttle_key.as_deref() {
            self.check_login_lockout(key).await?;
        }
        let Some(hash) = user.password_hash.as_deref() else {
            self.spend_password_verification(password).await;
            self.record_login_failure(throttle_key.as_deref()).await?;
            #[cfg(feature = "audit")]
            self.audit(
                AuditActor::User(user.id.clone()),
                "auth.step_up",
                AuditOutcome::Denied,
            )
            .await;
            return Err(AuthError::invalid_credentials());
        };
        let verified = self
            .password
            .verify(password.to_owned(), hash.to_owned())
            .await
            .map_err(|_| AuthError::internal("password verification failed"))?;
        if !verified {
            self.record_login_failure(throttle_key.as_deref()).await?;
            #[cfg(feature = "audit")]
            self.audit(
                AuditActor::User(user.id.clone()),
                "auth.step_up",
                AuditOutcome::Denied,
            )
            .await;
            return Err(AuthError::invalid_credentials());
        }
        self.clear_login_failures(throttle_key.as_deref()).await;
        self.mark_step_up(session)?;
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::User(user.id),
            "auth.step_up",
            AuditOutcome::Success,
        )
        .await;
        Ok(())
    }

    fn step_up_config(&self) -> StepUpConfig {
        StepUpConfig::new(self.config.step_up_ttl)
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
        let sessions = self.store.list_sessions(user_id, self.clock.now()).await?;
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
        self.issue_token_with_prefix(user_id, purpose, ttl, "")
    }

    fn issue_token_with_prefix(
        &self,
        user_id: &str,
        purpose: TokenPurpose,
        ttl: Duration,
        prefix: &str,
    ) -> AuthResult<(String, AuthToken)> {
        let raw = format!("{prefix}{}", new_raw_token());
        let now = self.clock.now();
        Ok((
            raw.clone(),
            AuthToken {
                token_hash: hash_token(&raw),
                user_id: user_id.to_owned(),
                purpose,
                expires_at: now.checked_add(ttl).unwrap_or(now),
            },
        ))
    }

    async fn send_mail(&self, to: &str, kind: AuthEmailKind, url: &str, locale: Option<&str>) {
        let Some(mailer) = &self.mailer else {
            return;
        };
        let content = match &self.email_templates {
            Some(templates) => templates.render(kind, locale, url),
            None => default_email(kind, url),
        };
        let html = text_to_html(&content.text);
        if mailer
            .send(AuthEmail {
                to: to.to_owned(),
                subject: content.subject,
                text: content.text,
                html: Some(html),
            })
            .await
            .is_err()
        {
            tracing::warn!("authentication email delivery failed");
        }
    }
}

fn dummy_password_hash() -> Option<&'static str> {
    static HASH: OnceLock<Option<String>> = OnceLock::new();
    HASH.get_or_init(|| {
        PasswordHasher::new()
            .hash_sync(b"keldstone-dummy-password")
            .ok()
    })
    .as_deref()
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
