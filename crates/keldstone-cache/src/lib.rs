//! Typed asynchronous cache with TTL, tag and prefix invalidation,
//! stale-while-revalidate, stale-on-error fallback, and per-key singleflight.
//!
//! The default build provides a bounded in-memory store. The optional `redis`
//! feature adds an explicit-index Redis store; both backends share the policy
//! and coalescing implemented by [`Cache`].
//!
//! # Semantics
//!
//! * **Freshness.** An entry is fresh until its TTL ends. It is *stale* for the
//!   following `stale_while_revalidate` window and is discarded after that.
//!   [`Cache::get`] only returns fresh values.
//! * **Coalescing.** [`Cache::get_or_load`] loads a missing or stale key
//!   synchronously. Concurrent callers for the same key share one loader
//!   execution (per `Cache` handle, in this process) and wait for its result.
//!   The first caller's TTL and tags are used for the write. If the leader is
//!   dropped or panics, waiting callers fail with a cancellation error instead
//!   of hanging; a later call can retry.
//! * **Stale fallback.** When a coalesced synchronous loader fails, the prior
//!   value is returned if it is still inside the stale window and
//!   [`CacheConfig::serve_stale_on_error`] is enabled. Otherwise the loader
//!   error is returned. A zero stale window disables fallback.
//! * **Stale-while-revalidate.** [`Cache::get_or_load_swr`] returns a stale
//!   value immediately and schedules one background refresh for that key. The
//!   refresh is coalesced with foreground loads and skipped if a load is
//!   already running, the loader limit is reached, or no Tokio runtime is
//!   available. A stale caller already has its value, so background failures
//!   do not surface to it.
//! * **Bounds.** The built-in stores evict entries at their configured
//!   capacity. At most `max_inflight_loaders` loader executions may run at
//!   once; callers waiting on an existing load do not consume a permit.
//!   Exhausting the loader limit fails a foreground load with an overloaded
//!   error (or returns stale fallback data), and simply skips an SWR refresh.
//! * **Clock.** Freshness and stale deadlines use an injected
//!   [`keldstone_clock::Clock`](https://docs.rs/keldstone-clock); the default is
//!   [`SystemClock`](keldstone_clock::SystemClock). Injection makes TTL and stale
//!   tests deterministic. The Redis store also applies native Redis expiry
//!   against real time, so pair it with `SystemClock`. Deadlines have
//!   millisecond resolution.
//! * **Invalidation.** Tags are exact strings. Prefixes are raw string
//!   prefixes; an empty prefix clears the namespace. Invalidation does not
//!   cancel or fence in-flight loads, so a load that finishes after the
//!   invalidation can repopulate a key.
//! * **Failures.** Cache errors carry safe, bounded messages and store
//!   implementations deliberately omit provider details. A write failure after
//!   a successful loader is ignored because the loaded value is still
//!   returned; direct writes return their errors. Entries that cannot be
//!   decoded are deleted and treated as misses. Store read errors propagate.
//!
//! # Example
//!
//! ```
//! use std::time::Duration;
//!
//! use keldstone_cache::{Cache, CacheConfig};
//!
//! # fn main() -> Result<(), keldstone_cache::CacheError> {
//! # let runtime = tokio::runtime::Builder::new_current_thread()
//! #     .build()
//! #     .expect("tokio runtime");
//! # runtime.block_on(async {
//! let cache = Cache::<String>::memory_with(CacheConfig::new(Duration::from_secs(30)));
//! cache.set("greeting", "hello".to_owned()).await?;
//! assert_eq!(cache.get("greeting").await?, Some("hello".to_owned()));
//! # Ok::<(), keldstone_cache::CacheError>(())
//! # })?;
//! # Ok(())
//! # }
//! ```
//!
//! # Features
//!
//! * `redis` — enables `RedisCacheStore` and `ConnectionManager`.
//!
//! # Redis indexes
//!
//! The Redis store keeps `{prefix}cache:value:{key}` records plus a sorted set
//! of live keys scored by stale deadline and one sorted set per tag. Tag
//! invalidation reads only that tag's set. Prefix invalidation reads the
//! bounded explicit key index and filters it in a Lua script; it never issues
//! `KEYS` or `SCAN`. The key index is capped by `max_entries` through eviction
//! in the write script, and index keys expire with their last member. The
//! tradeoff is that prefix invalidation is O(index size) in a single Redis
//! script, so very large namespaces should be partitioned by key prefix or
//! tag. See `RedisCacheStore` for the full layout.
//!
//! # Non-goals
//!
//! This crate is not a distributed lock or a cross-process singleflight
//! mechanism, does not cache HTTP responses (use Keldstone's response-cache
//! middleware), does not encrypt values, and does not provide the Node/JS
//! cache adapter. Serialization is fixed to JSON; custom serialization and
//! compression are out of scope.

mod cache;
mod error;
mod memory;
#[cfg(feature = "redis")]
mod redis_store;
mod store;

pub use cache::{Cache, CacheConfig, SetOptions};
pub use error::{CacheError, CacheResult};
pub use memory::MemoryCacheStore;
#[cfg(feature = "redis")]
pub use redis::aio::ConnectionManager;
#[cfg(feature = "redis")]
pub use redis_store::RedisCacheStore;
pub use store::{CacheRecord, CacheStore, CacheStoreFuture};
