//! High-level lease coordination API.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::LeaseResult;
use crate::backend::{LeaseBackend, LeaseStatus};
use crate::validation::{ttl_millis, validate_name, validate_owner};

/// Cloneable handle to a lease backend.
///
/// A manager can acquire and inspect leases. Granted [`Lease`] values carry
/// the backend handle they need for renewal and release.
#[derive(Clone)]
pub struct LeaseManager {
    backend: Arc<dyn LeaseBackend>,
}

impl LeaseManager {
    /// Wrap a backend in a manager.
    pub fn new<B>(backend: B) -> Self
    where
        B: LeaseBackend,
    {
        Self {
            backend: Arc::new(backend),
        }
    }

    /// Wrap an already shared backend in a manager.
    pub fn from_shared(backend: Arc<dyn LeaseBackend>) -> Self {
        Self { backend }
    }

    /// Try to acquire `name` for `ttl`.
    ///
    /// Returns `Ok(None)` when another active holder owns the lease. Expired
    /// leases can be acquired again with a higher fencing token.
    pub async fn try_acquire(&self, name: &str, ttl: Duration) -> LeaseResult<Option<Lease>> {
        validate_name(name)?;
        ttl_millis(ttl)?;
        let owner = uuid::Uuid::new_v4().simple().to_string();
        validate_owner(&owner)?;
        let Some(status) = self.backend.try_acquire(name, &owner, ttl).await? else {
            return Ok(None);
        };
        Ok(Some(Lease {
            backend: Arc::clone(&self.backend),
            name: name.to_owned(),
            owner,
            fencing_token: status.fencing_token,
            expires_at: status.expires_at,
        }))
    }

    /// Inspect the active lease for `name`.
    pub async fn inspect(&self, name: &str) -> LeaseResult<Option<LeaseStatus>> {
        validate_name(name)?;
        self.backend.inspect(name).await
    }

    /// Create an in-memory backend with the system clock and default bounds.
    #[cfg(feature = "memory")]
    pub fn memory() -> Self {
        Self::new(crate::memory::MemoryLeaseBackend::new())
    }

    /// Create an in-memory backend with an explicit clock.
    #[cfg(feature = "memory")]
    pub fn memory_with_clock(clock: Arc<dyn keldstone_clock::Clock>) -> Self {
        Self::new(crate::memory::MemoryLeaseBackend::with_clock(clock))
    }

    /// Connect to PostgreSQL and create the lease table and sequence when
    /// missing, using the default namespace.
    #[cfg(feature = "postgres")]
    pub async fn postgres(url: &str) -> LeaseResult<Self> {
        Ok(Self::new(
            crate::postgres::PostgresLeaseBackend::connect(url).await?,
        ))
    }

    /// Connect to PostgreSQL in a custom namespace and create the lease table
    /// and sequence when missing.
    #[cfg(feature = "postgres")]
    pub async fn postgres_with_namespace(
        url: &str,
        namespace: impl Into<String>,
    ) -> LeaseResult<Self> {
        Ok(Self::new(
            crate::postgres::PostgresLeaseBackend::connect_with_namespace(url, namespace).await?,
        ))
    }

    /// Connect to Redis using the default key prefix.
    #[cfg(feature = "redis")]
    pub async fn redis(url: &str) -> LeaseResult<Self> {
        Ok(Self::new(
            crate::redis::RedisLeaseBackend::connect(url).await?,
        ))
    }

    /// Connect to Redis using a custom key prefix.
    #[cfg(feature = "redis")]
    pub async fn redis_with_prefix(url: &str, prefix: impl Into<String>) -> LeaseResult<Self> {
        Ok(Self::new(
            crate::redis::RedisLeaseBackend::connect_with_prefix(url, prefix).await?,
        ))
    }
}

/// An acquired lease with its fencing token and expiry.
///
/// The private owner credential is bound to the handle. Renewal and release
/// require both that credential and the current fencing token, so a stale
/// handle cannot affect a newer holder. Dropping a lease does not release it;
/// the lease expires in the backend.
#[derive(Clone)]
pub struct Lease {
    backend: Arc<dyn LeaseBackend>,
    name: String,
    owner: String,
    fencing_token: u64,
    expires_at: SystemTime,
}

impl Lease {
    /// Lease name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Fencing token for this lease generation.
    ///
    /// Pass this token to fenced resources and compare it there. Tokens are
    /// opaque, monotonic per name, and may have gaps.
    pub fn fencing_token(&self) -> u64 {
        self.fencing_token
    }

    /// Lease expiry as reported by the backend.
    ///
    /// For Redis this is a client wall-clock estimate. The backend is always
    /// authoritative for whether renewal or release succeeds.
    pub fn expires_at(&self) -> SystemTime {
        self.expires_at
    }

    /// Whether the locally reported expiry is at or before `now`.
    ///
    /// This is an advisory local check. A stale handle still cannot renew or
    /// release after expiry because the backend enforces the current token.
    pub fn is_expired_at(&self, now: SystemTime) -> bool {
        self.expires_at <= now
    }

    /// Time remaining before the locally reported expiry, saturating at zero.
    pub fn remaining_at(&self, now: SystemTime) -> Duration {
        self.expires_at
            .duration_since(now)
            .unwrap_or(Duration::ZERO)
    }

    /// Ask the backend whether this handle is still the current holder.
    ///
    /// Returns `true` only when the backend still reports this handle's
    /// fencing token for the lease. Expired, released, or replaced handles
    /// return `false`. This reads the backend and does not extend the lease.
    ///
    /// The result is advisory: ownership can still be lost immediately
    /// afterwards. Use it to stop work early, but protected resources must
    /// continue to compare [`fencing_token`](Self::fencing_token) with every
    /// write transaction. A backend error is returned rather than treated as
    /// ownership; the check never fails open.
    pub async fn is_current(&self) -> LeaseResult<bool> {
        Ok(self
            .backend
            .inspect(&self.name)
            .await?
            .is_some_and(|status| status.fencing_token == self.fencing_token))
    }

    /// Extend this lease, keeping its fencing token.
    ///
    /// Returns `Ok(false)` when the lease has expired or another holder owns
    /// it; callers must stop acting as the holder in that case. On success the
    /// local expiry is updated to the backend's new expiry.
    pub async fn renew(&mut self, ttl: Duration) -> LeaseResult<bool> {
        ttl_millis(ttl)?;
        let Some(status) = self
            .backend
            .renew(&self.name, &self.owner, self.fencing_token, ttl)
            .await?
        else {
            return Ok(false);
        };
        if status.fencing_token != self.fencing_token {
            return Err(crate::LeaseError::Backend("renew"));
        }
        self.expires_at = status.expires_at;
        Ok(true)
    }

    /// Release this lease if it is still current.
    ///
    /// Returns `Ok(true)` when the active lease was removed and `Ok(false)`
    /// when it had already expired or been replaced. Releasing consumes this
    /// handle to make accidental reuse harder; clones remain stale handles.
    pub async fn release(self) -> LeaseResult<bool> {
        self.backend
            .release(&self.name, &self.owner, self.fencing_token)
            .await
    }
}

impl fmt::Debug for Lease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Lease")
            .field("name", &self.name)
            .field("fencing_token", &self.fencing_token)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}
