//! Bounded, process-local lease backend with an injectable clock.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use keldstone_clock::{Clock, SystemClock};

use crate::backend::{LeaseBackend, LeaseFuture, LeaseStatus};
use crate::validation::{ttl_millis, validate_name, validate_owner};
use crate::{LeaseError, LeaseResult};

const DEFAULT_CAPACITY: usize = 1024;
const MAX_CAPACITY: usize = 65_536;

/// Bounded in-memory lease backend for tests and single-process use.
///
/// The backend is not shared across processes and does not survive a restart.
/// Expiry uses the injected [`Clock`], making it deterministic with
/// [`keldstone_clock::ManualClock`]. Expired entries are reclaimed lazily on
/// acquisition, renewal, release, or inspection. Active entries are never
/// evicted; once the capacity is exhausted, new acquisitions fail with
/// [`LeaseError::Capacity`].
#[derive(Clone)]
pub struct MemoryLeaseBackend {
    clock: Arc<dyn Clock>,
    capacity: usize,
    state: Arc<Mutex<MemoryState>>,
}

struct MemoryState {
    entries: HashMap<String, MemoryLease>,
    next_token: u64,
}

struct MemoryLease {
    owner: String,
    fencing_token: u64,
    expires_at: SystemTime,
}

impl MemoryLeaseBackend {
    /// Create a backend with the system clock and default capacity.
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemClock::new()))
    }

    /// Create a backend with an explicit clock and default capacity.
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            capacity: DEFAULT_CAPACITY,
            state: Arc::new(Mutex::new(MemoryState {
                entries: HashMap::new(),
                next_token: 0,
            })),
        }
    }

    /// Set the maximum number of active leases.
    ///
    /// The capacity is clamped to `1..=65_536`. Expired entries still count
    /// toward the limit until they are lazily reclaimed.
    pub fn capacity(mut self, capacity: usize) -> Self {
        self.capacity = capacity.clamp(1, MAX_CAPACITY);
        self
    }

    fn lock(&self) -> LeaseResult<std::sync::MutexGuard<'_, MemoryState>> {
        self.state.lock().map_err(|_| LeaseError::Backend("memory"))
    }

    fn deadline(
        now: SystemTime,
        ttl: Duration,
        operation: &'static str,
    ) -> LeaseResult<SystemTime> {
        now.checked_add(ttl).ok_or(LeaseError::Backend(operation))
    }
}

impl Default for MemoryLeaseBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl LeaseBackend for MemoryLeaseBackend {
    fn try_acquire<'a>(
        &'a self,
        name: &'a str,
        owner: &'a str,
        ttl: Duration,
    ) -> LeaseFuture<'a, Option<LeaseStatus>> {
        Box::pin(async move {
            validate_name(name)?;
            validate_owner(owner)?;
            ttl_millis(ttl)?;
            let now = self.clock.now();
            let deadline = Self::deadline(now, ttl, "memory acquire")?;
            let mut state = self.lock()?;
            if let Some(entry) = state.entries.get(name)
                && entry.expires_at > now
            {
                return Ok(None);
            }
            if !state.entries.contains_key(name) && state.entries.len() >= self.capacity {
                state.entries.retain(|_, entry| entry.expires_at > now);
                if state.entries.len() >= self.capacity {
                    return Err(LeaseError::Capacity);
                }
            }
            let token = state
                .next_token
                .checked_add(1)
                .ok_or(LeaseError::Backend("memory token"))?;
            state.next_token = token;
            state.entries.insert(
                name.to_owned(),
                MemoryLease {
                    owner: owner.to_owned(),
                    fencing_token: token,
                    expires_at: deadline,
                },
            );
            Ok(Some(LeaseStatus {
                fencing_token: token,
                expires_at: deadline,
            }))
        })
    }

    fn renew<'a>(
        &'a self,
        name: &'a str,
        owner: &'a str,
        fencing_token: u64,
        ttl: Duration,
    ) -> LeaseFuture<'a, Option<LeaseStatus>> {
        Box::pin(async move {
            validate_name(name)?;
            validate_owner(owner)?;
            ttl_millis(ttl)?;
            let now = self.clock.now();
            let deadline = Self::deadline(now, ttl, "memory renew")?;
            let mut state = self.lock()?;
            let expired = state
                .entries
                .get(name)
                .is_some_and(|entry| entry.expires_at <= now);
            if expired {
                state.entries.remove(name);
                return Ok(None);
            }
            let Some(entry) = state.entries.get_mut(name) else {
                return Ok(None);
            };
            if entry.owner != owner || entry.fencing_token != fencing_token {
                return Ok(None);
            }
            entry.expires_at = deadline;
            Ok(Some(LeaseStatus {
                fencing_token,
                expires_at: deadline,
            }))
        })
    }

    fn release<'a>(
        &'a self,
        name: &'a str,
        owner: &'a str,
        fencing_token: u64,
    ) -> LeaseFuture<'a, bool> {
        Box::pin(async move {
            validate_name(name)?;
            validate_owner(owner)?;
            let now = self.clock.now();
            let mut state = self.lock()?;
            let outcome = match state.entries.get(name) {
                None => None,
                Some(entry) if entry.expires_at <= now => Some(false),
                Some(entry) if entry.owner == owner && entry.fencing_token == fencing_token => {
                    Some(true)
                }
                Some(_) => None,
            };
            match outcome {
                Some(released) => {
                    state.entries.remove(name);
                    Ok(released)
                }
                None => Ok(false),
            }
        })
    }

    fn inspect<'a>(&'a self, name: &'a str) -> LeaseFuture<'a, Option<LeaseStatus>> {
        Box::pin(async move {
            validate_name(name)?;
            let now = self.clock.now();
            let mut state = self.lock()?;
            let status = state.entries.get(name).map(|entry| LeaseStatus {
                fencing_token: entry.fencing_token,
                expires_at: entry.expires_at,
            });
            match status {
                None => Ok(None),
                Some(status) if status.expires_at <= now => {
                    state.entries.remove(name);
                    Ok(None)
                }
                Some(status) => Ok(Some(status)),
            }
        })
    }
}
