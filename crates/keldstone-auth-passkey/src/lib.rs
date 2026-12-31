//! WebAuthn passkey registration/authentication ceremonies and app-owned
//! credential storage.
//!
//! Ceremony state is held server-side by this service with a short TTL. The
//! service never serializes ceremony state into a client cookie; applications
//! that run multiple replicas must route a ceremony to the replica that holds
//! its pending state or provide a shared pending-state store.
//! Ceremony expiry reads an injected [`keldstone_clock::Clock`]; the default is
//! [`keldstone_clock::SystemClock`] (`with_clock` replaces it for deterministic
//! tests).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use keldstone_clock::{Clock, SystemClock};
use serde::Serialize;
use webauthn_rs::prelude::{
    CreationChallengeResponse, Passkey, PasskeyAuthentication, PasskeyRegistration,
    PublicKeyCredential, RegisterPublicKeyCredential, RequestChallengeResponse, Url, Webauthn,
    WebauthnBuilder,
};

mod routes;
pub use routes::PasskeyRouter;

/// A passkey operation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyError {
    message: String,
}

impl PasskeyError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for PasskeyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for PasskeyError {}

/// Passkey result alias.
pub type PasskeyResult<T> = Result<T, PasskeyError>;

/// Boxed passkey-store future.
pub type PasskeyStoreFuture<'a, T> = Pin<Box<dyn Future<Output = PasskeyResult<T>> + Send + 'a>>;

/// Application-owned passkey persistence.
pub trait PasskeyStore: Send + Sync + 'static {
    /// Load all passkeys belonging to a user.
    fn load<'a>(&'a self, user_id: &'a str) -> PasskeyStoreFuture<'a, Vec<Passkey>>;
    /// Replace a user's passkey set after a registration or counter update.
    fn save<'a>(&'a self, user_id: &'a str, passkeys: &'a [Passkey]) -> PasskeyStoreFuture<'a, ()>;
}

/// In-memory passkey store for tests and single-process applications.
#[derive(Clone, Default)]
pub struct MemoryPasskeyStore {
    entries: Arc<Mutex<HashMap<String, Vec<Passkey>>>>,
}

impl MemoryPasskeyStore {
    /// Create an empty store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl PasskeyStore for MemoryPasskeyStore {
    fn load<'a>(&'a self, user_id: &'a str) -> PasskeyStoreFuture<'a, Vec<Passkey>> {
        Box::pin(async move {
            let entries = self
                .entries
                .lock()
                .map_err(|_| PasskeyError::new("passkey store lock poisoned"))?;
            Ok(entries.get(user_id).cloned().unwrap_or_default())
        })
    }

    fn save<'a>(&'a self, user_id: &'a str, passkeys: &'a [Passkey]) -> PasskeyStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut entries = self
                .entries
                .lock()
                .map_err(|_| PasskeyError::new("passkey store lock poisoned"))?;
            entries.insert(user_id.to_owned(), passkeys.to_vec());
            Ok(())
        })
    }
}

/// Registration challenge returned to the browser.
#[derive(Debug, Serialize)]
pub struct PasskeyRegistrationStart {
    /// Opaque server-side ceremony id for the finish call.
    pub ceremony_id: String,
    /// WebAuthn creation options.
    pub challenge: CreationChallengeResponse,
}

/// Authentication challenge returned to the browser.
#[derive(Debug, Serialize)]
pub struct PasskeyAuthenticationStart {
    /// Opaque server-side ceremony id for the finish call.
    pub ceremony_id: String,
    /// WebAuthn request options.
    pub challenge: RequestChallengeResponse,
}

/// Successful passkey authentication identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyAuthenticationSuccess {
    /// User id that owns the credential.
    pub user_id: String,
}

enum Pending {
    Registration {
        user_id: String,
        state: PasskeyRegistration,
    },
    Authentication {
        user_id: String,
        state: PasskeyAuthentication,
    },
}

struct PendingEntry {
    pending: Pending,
    expires_at: SystemTime,
}

/// Passkey ceremony service.
#[derive(Clone)]
pub struct PasskeyService {
    webauthn: Webauthn,
    store: Arc<dyn PasskeyStore>,
    pending: Arc<Mutex<HashMap<String, PendingEntry>>>,
    ttl: Duration,
    clock: Arc<dyn Clock>,
}

impl std::panic::UnwindSafe for PasskeyService {}
impl std::panic::RefUnwindSafe for PasskeyService {}

impl PasskeyService {
    /// Create a service for a relying party id and origin.
    pub fn new(
        rp_id: impl Into<String>,
        origin: &str,
        store: impl PasskeyStore,
    ) -> PasskeyResult<Self> {
        let origin = Url::parse(origin).map_err(|_| PasskeyError::new("invalid RP origin"))?;
        let rp_id = rp_id.into();
        let builder = WebauthnBuilder::new(&rp_id, &origin)
            .map_err(|_| PasskeyError::new("invalid WebAuthn relying-party configuration"))?;
        let webauthn = builder
            .build()
            .map_err(|_| PasskeyError::new("could not build WebAuthn configuration"))?;
        Ok(Self {
            webauthn,
            store: Arc::new(store),
            pending: Arc::new(Mutex::new(HashMap::new())),
            ttl: Duration::from_secs(600),
            clock: Arc::new(SystemClock::new()),
        })
    }

    /// Bound ceremony-state lifetime.
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// Replace the clock used for ceremony expiry and cleanup.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Begin passkey registration for an authenticated user.
    pub async fn start_registration(
        &self,
        user_id: &str,
        username: &str,
        display_name: &str,
    ) -> PasskeyResult<PasskeyRegistrationStart> {
        if user_id.trim().is_empty() || username.trim().is_empty() {
            return Err(PasskeyError::new(
                "registration user information is invalid",
            ));
        }
        self.cleanup();
        let existing = self.store.load(user_id).await?;
        let exclude = existing
            .iter()
            .map(|passkey| passkey.cred_id().clone())
            .collect::<Vec<_>>();
        let (challenge, state) = self
            .webauthn
            .start_passkey_registration(
                webauthn_rs::prelude::Uuid::new_v4(),
                username,
                display_name,
                Some(exclude),
            )
            .map_err(|_| PasskeyError::new("could not start passkey registration"))?;
        let ceremony_id = uuid::Uuid::new_v4().to_string();
        self.insert(
            ceremony_id.clone(),
            Pending::Registration {
                user_id: user_id.to_owned(),
                state,
            },
        )?;
        Ok(PasskeyRegistrationStart {
            ceremony_id,
            challenge,
        })
    }

    /// Complete passkey registration and persist the credential.
    pub async fn finish_registration(
        &self,
        user_id: &str,
        ceremony_id: &str,
        credential: RegisterPublicKeyCredential,
    ) -> PasskeyResult<Passkey> {
        let pending = self.take(ceremony_id)?;
        let Pending::Registration {
            user_id: pending_user,
            state,
        } = pending
        else {
            return Err(PasskeyError::new("ceremony type mismatch"));
        };
        if pending_user != user_id {
            return Err(PasskeyError::new("ceremony user mismatch"));
        }
        let passkey = self
            .webauthn
            .finish_passkey_registration(&credential, &state)
            .map_err(|_| PasskeyError::new("passkey registration verification failed"))?;
        let mut passkeys = self.store.load(user_id).await?;
        if passkeys
            .iter()
            .any(|existing| existing.cred_id() == passkey.cred_id())
        {
            return Err(PasskeyError::new("credential is already registered"));
        }
        passkeys.push(passkey.clone());
        self.store.save(user_id, &passkeys).await?;
        Ok(passkey)
    }

    /// Begin passkey authentication for a known user.
    pub async fn start_authentication(
        &self,
        user_id: &str,
    ) -> PasskeyResult<PasskeyAuthenticationStart> {
        self.cleanup();
        let passkeys = self.store.load(user_id).await?;
        if passkeys.is_empty() {
            return Err(PasskeyError::new("user has no registered passkeys"));
        }
        let (challenge, state) = self
            .webauthn
            .start_passkey_authentication(&passkeys)
            .map_err(|_| PasskeyError::new("could not start passkey authentication"))?;
        let ceremony_id = uuid::Uuid::new_v4().to_string();
        self.insert(
            ceremony_id.clone(),
            Pending::Authentication {
                user_id: user_id.to_owned(),
                state,
            },
        )?;
        Ok(PasskeyAuthenticationStart {
            ceremony_id,
            challenge,
        })
    }

    /// Complete passkey authentication and update the credential counter when
    /// the authenticator reports a change.
    pub async fn finish_authentication(
        &self,
        user_id: &str,
        ceremony_id: &str,
        credential: PublicKeyCredential,
    ) -> PasskeyResult<PasskeyAuthenticationSuccess> {
        self.finish_authentication_inner(Some(user_id), ceremony_id, credential)
            .await
    }

    /// Complete passkey authentication using the user bound to the ceremony.
    pub async fn finish_authentication_ceremony(
        &self,
        ceremony_id: &str,
        credential: PublicKeyCredential,
    ) -> PasskeyResult<PasskeyAuthenticationSuccess> {
        self.finish_authentication_inner(None, ceremony_id, credential)
            .await
    }

    async fn finish_authentication_inner(
        &self,
        expected_user_id: Option<&str>,
        ceremony_id: &str,
        credential: PublicKeyCredential,
    ) -> PasskeyResult<PasskeyAuthenticationSuccess> {
        let pending = self.take(ceremony_id)?;
        let Pending::Authentication {
            user_id: pending_user,
            state,
        } = pending
        else {
            return Err(PasskeyError::new("ceremony type mismatch"));
        };
        if expected_user_id.is_some_and(|expected| expected != pending_user) {
            return Err(PasskeyError::new("ceremony user mismatch"));
        }
        let user_id = pending_user;
        let result = self
            .webauthn
            .finish_passkey_authentication(&credential, &state)
            .map_err(|_| PasskeyError::new("passkey authentication verification failed"))?;
        let mut passkeys = self.store.load(&user_id).await?;
        let mut changed = false;
        for passkey in &mut passkeys {
            if passkey.cred_id() == result.cred_id() {
                changed = passkey.update_credential(&result).unwrap_or(false);
                break;
            }
        }
        if changed {
            self.store.save(&user_id, &passkeys).await?;
        }
        Ok(PasskeyAuthenticationSuccess { user_id })
    }

    fn insert(&self, ceremony_id: String, pending: Pending) -> PasskeyResult<()> {
        let mut guard = self
            .pending
            .lock()
            .map_err(|_| PasskeyError::new("passkey ceremony lock poisoned"))?;
        if guard.len() >= 10_000 {
            return Err(PasskeyError::new("too many pending passkey ceremonies"));
        }
        guard.insert(
            ceremony_id,
            PendingEntry {
                pending,
                expires_at: self.clock.now() + self.ttl,
            },
        );
        Ok(())
    }

    fn take(&self, ceremony_id: &str) -> PasskeyResult<Pending> {
        self.cleanup();
        let entry = self
            .pending
            .lock()
            .map_err(|_| PasskeyError::new("passkey ceremony lock poisoned"))?
            .remove(ceremony_id)
            .ok_or_else(|| PasskeyError::new("passkey ceremony is invalid or expired"))?;
        Ok(entry.pending)
    }

    fn cleanup(&self) {
        if let Ok(mut guard) = self.pending.lock() {
            let now = self.clock.now();
            guard.retain(|_, entry| entry.expires_at > now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keldstone_clock::ManualClock;
    use webauthn_authenticator_rs::prelude::{Url, WebauthnAuthenticator};
    use webauthn_authenticator_rs::softpasskey::SoftPasskey;

    #[test]
    fn registration_and_authentication_challenges_start_and_require_server_state() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let service =
                PasskeyService::new("localhost", "https://localhost", MemoryPasskeyStore::new())
                    .expect("service");
            let registration = service
                .start_registration("user-1", "alice@example.com", "Alice")
                .await
                .expect("registration start");
            assert!(!registration.ceremony_id.is_empty());
            serde_json::to_value(&registration.challenge).expect("challenge JSON");
            assert!(service.start_authentication("user-1").await.is_err());
        });
    }

    #[test]
    fn soft_authenticator_registers_and_authenticates_a_passkey() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let service =
                PasskeyService::new("localhost", "https://localhost", MemoryPasskeyStore::new())
                    .expect("service");
            let mut authenticator = SoftPasskey::new(true);
            let origin = Url::parse("https://localhost").expect("origin");

            let registration = service
                .start_registration("user-1", "alice@example.com", "Alice")
                .await
                .expect("registration start");
            let credential = authenticator
                .do_registration(origin.clone(), registration.challenge)
                .expect("authenticator registration");
            service
                .finish_registration("user-1", &registration.ceremony_id, credential)
                .await
                .expect("registration finish");

            let authentication = service
                .start_authentication("user-1")
                .await
                .expect("authentication start");
            let assertion = authenticator
                .do_authentication(origin, authentication.challenge)
                .expect("authenticator authentication");
            let success = service
                .finish_authentication_ceremony(&authentication.ceremony_id, assertion)
                .await
                .expect("authentication finish");
            assert_eq!(success.user_id, "user-1");
        });
    }

    #[test]
    fn ceremony_expiry_uses_the_injected_clock() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let clock = Arc::new(ManualClock::unix_epoch());
            let service =
                PasskeyService::new("localhost", "https://localhost", MemoryPasskeyStore::new())
                    .expect("service")
                    .with_ttl(Duration::from_secs(60))
                    .with_clock(clock.clone());
            let mut authenticator = SoftPasskey::new(true);
            let origin = Url::parse("https://localhost").expect("origin");

            // A system-clock cleanup would treat epoch+60s as long expired and
            // reject this ceremony; the injected clock keeps it live.
            let registration = service
                .start_registration("user-1", "alice@example.com", "Alice")
                .await
                .expect("registration start");
            let credential = authenticator
                .do_registration(origin.clone(), registration.challenge)
                .expect("authenticator registration");
            service
                .finish_registration("user-1", &registration.ceremony_id, credential)
                .await
                .expect("registration finish at the injected epoch");

            let authentication = service
                .start_authentication("user-1")
                .await
                .expect("authentication start");
            let assertion = authenticator
                .do_authentication(origin, authentication.challenge)
                .expect("authenticator authentication");
            clock.advance(Duration::from_secs(60));
            let error = service
                .finish_authentication_ceremony(&authentication.ceremony_id, assertion)
                .await
                .expect_err("ceremony must expire at the injected TTL");
            assert!(error.to_string().contains("expired"));
        });
    }
}
