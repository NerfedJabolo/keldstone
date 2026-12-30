//! Storage backend contract for the typed cache.

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};

use crate::CacheResult;

/// Boxed future returned by [`CacheStore`] operations.
pub type CacheStoreFuture<'a, T> = Pin<Box<dyn Future<Output = CacheResult<T>> + Send + 'a>>;

/// A raw value persisted by a [`CacheStore`].
///
/// The `payload` is the JSON-encoded application value. Stores treat it as an
/// opaque string and preserve it with the metadata. Deadlines are Unix
/// milliseconds so backends with native expiry (Redis) can use the same
/// record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheRecord {
    /// JSON-encoded application value.
    pub payload: String,
    /// Unix milliseconds after which the value is stale.
    pub expires_at_ms: u64,
    /// Unix milliseconds after which the value must be discarded.
    pub stale_until_ms: u64,
    /// Exact tag names attached to the value.
    pub tags: Vec<String>,
}

/// Storage backend used by [`Cache`](crate::Cache).
///
/// A store persists records, indexes and invalidation metadata. Freshness and
/// stale decisions are made by [`Cache`](crate::Cache) with its injected
/// clock, so stores must not shorten or extend the supplied deadlines.
///
/// Backends are expected to keep tag and prefix invalidation explicit. In
/// particular, implementations must not rely on scanning an unbounded
/// keyspace for request-path invalidation.
pub trait CacheStore: Send + Sync + 'static {
    /// Read one record without applying TTL or stale rules.
    fn get<'a>(&'a self, key: &'a str) -> CacheStoreFuture<'a, Option<CacheRecord>>;

    /// Insert or replace one record and its tag associations.
    fn set<'a>(&'a self, key: &'a str, record: CacheRecord) -> CacheStoreFuture<'a, ()>;

    /// Remove one key and its tag associations.
    fn delete<'a>(&'a self, key: &'a str) -> CacheStoreFuture<'a, ()>;

    /// Remove every key tagged exactly with `tag`.
    fn invalidate_tag<'a>(&'a self, tag: &'a str) -> CacheStoreFuture<'a, ()>;

    /// Remove every key whose name starts with `prefix`.
    fn invalidate_prefix<'a>(&'a self, prefix: &'a str) -> CacheStoreFuture<'a, ()>;

    /// Return the concrete Redis store when this backend supports the opt-in
    /// distributed-fill guarded-write path.
    ///
    /// The default implementation returns `None`, so custom stores fail closed
    /// for distributed fills instead of writing without a fencing guard.
    #[cfg(feature = "redis")]
    #[doc(hidden)]
    fn as_redis_cache_store(&self) -> Option<&crate::RedisCacheStore> {
        None
    }
}
