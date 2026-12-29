//! Per-account login failure tracking and lockout policy.
//!
//! Lockout state is intentionally separate from [`AuthStore`](crate::AuthStore)
//! so applications can use the in-memory store, a SQLx store from
//! `keldstone-auth-sqlx`, or their own implementation without changing their
//! account schema.
//!
//! [`AuthService`](crate::AuthService) enables lockout only when
//! [`AuthService::with_login_throttle`](crate::AuthService::with_login_throttle)
//! is called. Stores persist only failure counters and timestamps keyed by an
//! opaque [`account_key`] derived from the normalized email address; raw email
//! addresses, user ids, and passwords are never stored.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::error::{AuthError, AuthResult};

/// A boxed login-lockout-store future.
pub type LoginLockoutFuture<'a, T> = Pin<Box<dyn Future<Output = AuthResult<T>> + Send + 'a>>;

/// Failure state for one account key.
///
/// `window_started_at` is the timestamp of the first failure in the current
/// observation window. `locked_until` is present while the account is locked.
/// All timestamps come from the injected `keldstone-clock::Clock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginLockoutState {
    /// Number of failed login attempts in the current observation window.
    pub failures: u32,
    /// Start of the current observation window.
    pub window_started_at: SystemTime,
    /// End of an active lockout, when the account is locked.
    pub locked_until: Option<SystemTime>,
}

/// Tunable account lockout policy.
///
/// Values are clamped to safe bounds by
/// [`AuthService::with_login_throttle`](crate::AuthService::with_login_throttle):
/// the threshold is at least one and at most 10,000, the observation window
/// and lock duration are at least one millisecond and at most 30 days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginThrottleConfig {
    /// Failures within the observation window required to lock the account.
    pub max_failures: u32,
    /// Window in which failures are counted from the first failure.
    pub observation_window: Duration,
    /// How long the account stays locked once the threshold is reached.
    pub lock_duration: Duration,
}

impl Default for LoginThrottleConfig {
    fn default() -> Self {
        Self {
            max_failures: 5,
            observation_window: Duration::from_secs(15 * 60),
            lock_duration: Duration::from_secs(15 * 60),
        }
    }
}

impl LoginThrottleConfig {
    /// Create a policy from explicit values, clamped to safe bounds.
    pub fn new(max_failures: u32, observation_window: Duration, lock_duration: Duration) -> Self {
        Self {
            max_failures,
            observation_window,
            lock_duration,
        }
        .bounded()
    }

    pub(crate) fn bounded(self) -> Self {
        const MIN_DURATION: Duration = Duration::from_millis(1);
        const MAX_DURATION: Duration = Duration::from_secs(30 * 24 * 60 * 60);
        Self {
            max_failures: self.max_failures.clamp(1, 10_000),
            observation_window: self.observation_window.clamp(MIN_DURATION, MAX_DURATION),
            lock_duration: self.lock_duration.clamp(MIN_DURATION, MAX_DURATION),
        }
    }
}

/// Persistence for per-account login failure state.
///
/// The trait is async and object safe so [`AuthService`](crate::AuthService)
/// can hold any store behind an `Arc`. Implementations should treat keys as
/// opaque strings and must not log them together with credentials.
pub trait LoginLockoutStore: Send + Sync + 'static {
    /// Load the current state for an account key.
    fn load<'a>(
        &'a self,
        account_key: &'a str,
    ) -> LoginLockoutFuture<'a, Option<LoginLockoutState>>;

    /// Persist one account's failure state.
    fn save<'a>(
        &'a self,
        account_key: &'a str,
        state: LoginLockoutState,
    ) -> LoginLockoutFuture<'a, ()>;

    /// Remove all failure state for an account key.
    fn clear<'a>(&'a self, account_key: &'a str) -> LoginLockoutFuture<'a, ()>;
}

/// Derive the opaque account key used for failure tracking.
///
/// The email address is trimmed and ASCII-lowercased before hashing, matching
/// [`AuthService`](crate::AuthService) normalization. The result is a 64-byte
/// lowercase SHA-256 hex digest, so stores do not persist raw email addresses.
pub fn account_key(email: &str) -> String {
    let normalized = email.trim().to_ascii_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    let mut output = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

/// Bounded in-memory login lockout store for tests and single-process use.
///
/// The store retains at most [`MemoryLoginLockoutStore::with_max_entries`]
/// accounts. When full, the least recently loaded or saved account is evicted.
/// Eviction trades memory for tracking coverage, so multi-instance deployments
/// should use a shared store such as the SQLx implementation.
#[derive(Clone)]
pub struct MemoryLoginLockoutStore {
    entries: Arc<Mutex<MemoryLockoutState>>,
    max_entries: usize,
}

struct MemoryLockoutState {
    entries: HashMap<String, MemoryLockoutEntry>,
    tick: u64,
}

struct MemoryLockoutEntry {
    state: LoginLockoutState,
    last_used: u64,
}

impl Default for MemoryLoginLockoutStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryLoginLockoutStore {
    /// Create an empty store with a default cap of 4096 accounts.
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Mutex::new(MemoryLockoutState {
                entries: HashMap::new(),
                tick: 0,
            })),
            max_entries: 4096,
        }
    }

    /// Set the maximum number of retained account entries.
    pub fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries.max(1);
        self
    }
}

impl LoginLockoutStore for MemoryLoginLockoutStore {
    fn load<'a>(
        &'a self,
        account_key: &'a str,
    ) -> LoginLockoutFuture<'a, Option<LoginLockoutState>> {
        let entries = Arc::clone(&self.entries);
        let account_key = account_key.to_owned();
        Box::pin(async move {
            let mut state = entries
                .lock()
                .map_err(|_| AuthError::internal("login lockout store lock poisoned"))?;
            state.tick = state.tick.wrapping_add(1);
            let tick = state.tick;
            let Some(entry) = state.entries.get_mut(&account_key) else {
                return Ok(None);
            };
            entry.last_used = tick;
            Ok(Some(entry.state))
        })
    }

    fn save<'a>(
        &'a self,
        account_key: &'a str,
        lockout: LoginLockoutState,
    ) -> LoginLockoutFuture<'a, ()> {
        let entries = Arc::clone(&self.entries);
        let account_key = account_key.to_owned();
        let max_entries = self.max_entries;
        Box::pin(async move {
            let mut state = entries
                .lock()
                .map_err(|_| AuthError::internal("login lockout store lock poisoned"))?;
            state.tick = state.tick.wrapping_add(1);
            let tick = state.tick;
            if !state.entries.contains_key(&account_key)
                && state.entries.len() >= max_entries
                && let Some(oldest) = state
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(key, _)| key.clone())
            {
                state.entries.remove(&oldest);
            }
            state.entries.insert(
                account_key,
                MemoryLockoutEntry {
                    state: lockout,
                    last_used: tick,
                },
            );
            Ok(())
        })
    }

    fn clear<'a>(&'a self, account_key: &'a str) -> LoginLockoutFuture<'a, ()> {
        let entries = Arc::clone(&self.entries);
        let account_key = account_key.to_owned();
        Box::pin(async move {
            let mut state = entries
                .lock()
                .map_err(|_| AuthError::internal("login lockout store lock poisoned"))?;
            state.entries.remove(&account_key);
            Ok(())
        })
    }
}

/// Whether a state still applies at `now`.
///
/// An expired lock or an observation window that has elapsed is treated as no
/// state at all, so the next attempt starts with a fresh window.
pub(crate) fn state_is_live(
    state: &LoginLockoutState,
    now: SystemTime,
    config: &LoginThrottleConfig,
) -> bool {
    match state.locked_until {
        Some(until) => until > now,
        None => match now.duration_since(state.window_started_at) {
            Ok(elapsed) => elapsed < config.observation_window,
            // A clock that moved backwards must not silently disable the
            // throttle.
            Err(_) => true,
        },
    }
}

/// Compute the next failure state after one invalid credential attempt.
pub(crate) fn next_failure_state(
    current: Option<LoginLockoutState>,
    now: SystemTime,
    config: &LoginThrottleConfig,
) -> LoginLockoutState {
    let current = current.filter(|state| state_is_live(state, now, config));
    let Some(mut state) = current else {
        let failures = 1;
        let locked_until = (failures >= config.max_failures)
            .then(|| now.checked_add(config.lock_duration).unwrap_or(now));
        return LoginLockoutState {
            failures,
            window_started_at: now,
            locked_until,
        };
    };
    if state.locked_until.is_some() {
        return state;
    }
    state.failures = state.failures.saturating_add(1);
    if state.failures >= config.max_failures {
        state.locked_until = Some(now.checked_add(config.lock_duration).unwrap_or(now));
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> LoginThrottleConfig {
        LoginThrottleConfig::new(3, Duration::from_secs(60), Duration::from_secs(120))
    }

    #[test]
    fn config_is_clamped_to_safe_bounds() {
        let zero = LoginThrottleConfig::new(0, Duration::ZERO, Duration::ZERO);
        assert_eq!(zero.max_failures, 1);
        assert_eq!(zero.observation_window, Duration::from_millis(1));
        assert_eq!(zero.lock_duration, Duration::from_millis(1));

        let huge = LoginThrottleConfig::new(
            u32::MAX,
            Duration::from_secs(u64::MAX / 2),
            Duration::from_secs(u64::MAX / 2),
        );
        assert_eq!(huge.max_failures, 10_000);
        assert_eq!(
            huge.observation_window,
            Duration::from_secs(30 * 24 * 60 * 60)
        );
        assert_eq!(huge.lock_duration, Duration::from_secs(30 * 24 * 60 * 60));
    }

    #[test]
    fn account_keys_are_normalized_hashes() {
        let first = account_key(" Alice@Example.com ");
        let second = account_key("alice@example.com");
        assert_eq!(first, second);
        assert_eq!(first.len(), 64);
        assert!(!first.contains("alice"));
        assert!(first.bytes().all(|byte| !byte.is_ascii_uppercase()));
    }

    #[test]
    fn failures_lock_at_threshold_and_window_resets() {
        let config = config();
        let start = SystemTime::UNIX_EPOCH;
        let mut state = None;
        for _ in 0..2 {
            state = Some(next_failure_state(state, start, &config));
        }
        let state = state.expect("state");
        assert_eq!(state.failures, 2);
        assert!(state.locked_until.is_none());
        assert!(state_is_live(&state, start, &config));

        let later = start + Duration::from_secs(61);
        assert!(!state_is_live(&state, later, &config));
        let fresh = next_failure_state(Some(state), later, &config);
        assert_eq!(fresh.failures, 1);
        assert_eq!(fresh.window_started_at, later);
        assert!(fresh.locked_until.is_none());
    }

    #[test]
    fn lock_expiry_starts_a_fresh_window() {
        let config = config();
        let start = SystemTime::UNIX_EPOCH;
        let mut state = None;
        for _ in 0..3 {
            state = Some(next_failure_state(state, start, &config));
        }
        let state = state.expect("state");
        let until = state.locked_until.expect("locked");
        assert_eq!(until, start + Duration::from_secs(120));
        assert!(state_is_live(&state, start, &config));
        assert!(!state_is_live(&state, until, &config));
        let fresh = next_failure_state(Some(state), until, &config);
        assert_eq!(fresh.failures, 1);
        assert!(fresh.locked_until.is_none());
    }

    #[tokio::test]
    async fn memory_store_is_bounded_and_round_trips() {
        let store = MemoryLoginLockoutStore::new().with_max_entries(2);
        let now = SystemTime::UNIX_EPOCH;
        let state = LoginLockoutState {
            failures: 1,
            window_started_at: now,
            locked_until: None,
        };
        store.save("a", state).await.expect("save a");
        store.save("b", state).await.expect("save b");
        store.load("a").await.expect("load a");
        store.save("c", state).await.expect("save c");
        assert!(store.load("b").await.expect("load b").is_none());
        assert!(store.load("a").await.expect("load a").is_some());
        assert!(store.load("c").await.expect("load c").is_some());
        store.clear("a").await.expect("clear a");
        assert!(store.load("a").await.expect("load a").is_none());
    }
}
