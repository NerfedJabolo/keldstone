//! Storage boundary for fenced leases.

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, SystemTime};

use crate::LeaseResult;

/// Boxed future returned by lease backends.
pub type LeaseFuture<'a, T> = Pin<Box<dyn Future<Output = LeaseResult<T>> + Send + 'a>>;

/// Current fencing token and expiry of an active lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseStatus {
    /// Fencing token for this lease generation.
    pub fencing_token: u64,
    /// Expiry as reported by the backend. For Redis this is a client-clock
    /// estimate; the server-side key TTL remains authoritative.
    pub expires_at: SystemTime,
}

/// Storage operations required by [`crate::LeaseManager`].
///
/// Implementations must make acquisition, renewal, and release atomic with
/// respect to concurrent callers. They must also enforce that renewal and
/// release require both the current owner credential and current fencing
/// token, so a stale holder can never extend or clear a newer lease.
/// Operations must fail closed: if backend state cannot be read or verified,
/// return an error instead of reporting ownership or success.
///
/// The `owner` argument is an opaque holder capability. Implementations must
/// not log it, expose it through diagnostics, or return it from inspection.
///
/// Applications normally use [`crate::LeaseManager`] instead of calling this
/// trait directly. Custom backends should validate names, namespaces, owner
/// credentials, and TTLs with the same bounded rules as the built-in backends.
pub trait LeaseBackend: Send + Sync + 'static {
    /// Atomically acquire `name` for `owner` when it is free or expired.
    ///
    /// Returns `None` on contention. A successful acquisition returns a
    /// fencing token strictly greater than any token previously issued for
    /// `name` by this backend.
    fn try_acquire<'a>(
        &'a self,
        name: &'a str,
        owner: &'a str,
        ttl: Duration,
    ) -> LeaseFuture<'a, Option<LeaseStatus>>;

    /// Extend an active lease held by `owner` with `fencing_token`.
    ///
    /// Returns `None` when the lease has expired or when either the owner
    /// credential or fencing token does not match the current holder. A
    /// successful renewal keeps the same fencing token.
    fn renew<'a>(
        &'a self,
        name: &'a str,
        owner: &'a str,
        fencing_token: u64,
        ttl: Duration,
    ) -> LeaseFuture<'a, Option<LeaseStatus>>;

    /// Release an active lease held by `owner` with `fencing_token`.
    ///
    /// Returns `true` only when this caller removed the current active lease.
    /// Expired, stale, or non-matching holders return `false` and must not
    /// alter or delete a newer holder's state.
    fn release<'a>(
        &'a self,
        name: &'a str,
        owner: &'a str,
        fencing_token: u64,
    ) -> LeaseFuture<'a, bool>;

    /// Return the current active lease or `None` when absent or expired.
    fn inspect<'a>(&'a self, name: &'a str) -> LeaseFuture<'a, Option<LeaseStatus>>;
}
