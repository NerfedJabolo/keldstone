//! Typed cache facade with freshness policy, invalidation and coalescing.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone_clock::{Clock, SystemClock};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

use crate::{CacheError, CacheRecord, CacheResult, CacheStore, MemoryCacheStore};

const DEFAULT_TTL: Duration = Duration::from_secs(60);
const DEFAULT_MAX_ENTRIES: usize = 1024;
const DEFAULT_MAX_INFLIGHT_LOADERS: usize = 64;

/// Cache policy shared by every operation on a [`Cache`].
///
/// The stale window is `stale_while_revalidate` after the TTL. Within that
/// window an entry can be served instead of waiting for a loader; after it the
/// entry is discarded. Deadlines have millisecond resolution.
#[derive(Debug, Clone)]
pub struct CacheConfig {
    ttl: Duration,
    stale_while_revalidate: Duration,
    serve_stale_on_error: bool,
    max_entries: usize,
    max_inflight_loaders: usize,
}

impl CacheConfig {
    /// Create a configuration with the given default TTL.
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            stale_while_revalidate: Duration::ZERO,
            serve_stale_on_error: true,
            max_entries: DEFAULT_MAX_ENTRIES,
            max_inflight_loaders: DEFAULT_MAX_INFLIGHT_LOADERS,
        }
    }

    /// Replace the default TTL used by [`Cache::set`] and [`Cache::get_or_load`].
    pub fn ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// Allow stale entries to be served for this long after their TTL.
    ///
    /// A zero window disables both stale-while-revalidate and stale-on-error
    /// fallback.
    pub fn stale_while_revalidate(mut self, window: Duration) -> Self {
        self.stale_while_revalidate = window;
        self
    }

    /// Return a stale entry when a waiting loader fails.
    ///
    /// This only applies while the entry is still inside the stale window.
    /// It defaults to `true`.
    pub fn serve_stale_on_error(mut self, enabled: bool) -> Self {
        self.serve_stale_on_error = enabled;
        self
    }

    /// Bound the number of entries stored by the built-in stores.
    ///
    /// Values below one are raised to one.
    pub fn max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries.max(1);
        self
    }

    /// Bound the number of loader executions that may run concurrently.
    ///
    /// Values below one are raised to one. Waiting callers that join an
    /// existing load do not consume a permit.
    pub fn max_inflight_loaders(mut self, max_inflight_loaders: usize) -> Self {
        self.max_inflight_loaders = max_inflight_loaders.max(1);
        self
    }
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self::new(DEFAULT_TTL)
    }
}

/// TTL and tags applied when a value is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetOptions {
    ttl: Duration,
    tags: Vec<String>,
}

impl SetOptions {
    /// Create options with a per-entry TTL and no tags.
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            tags: Vec::new(),
        }
    }

    /// Attach one exact-match invalidation tag.
    ///
    /// Empty and duplicate tags are ignored.
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.push_tag(tag.into());
        self
    }

    /// Attach several exact-match invalidation tags.
    pub fn tags<I>(mut self, tags: I) -> Self
    where
        I: IntoIterator,
        I::Item: Into<String>,
    {
        for tag in tags {
            self.push_tag(tag.into());
        }
        self
    }

    fn push_tag(&mut self, tag: String) {
        if !tag.is_empty() && !self.tags.contains(&tag) {
            self.tags.push(tag);
        }
    }
}

/// A typed asynchronous cache.
///
/// `Cache<T>` serializes values with JSON so the same semantics apply to the
/// in-memory and Redis stores. Freshness, stale windows, and invalidation are
/// governed by the policy and clock described on this crate's root module.
pub struct Cache<T>
where
    T: Clone + Send + Sync + 'static,
{
    inner: Arc<Inner<T>>,
}

impl<T> Clone for Cache<T>
where
    T: Clone + Send + Sync + 'static,
{
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

struct Inner<T>
where
    T: Clone + Send + Sync + 'static,
{
    store: Arc<dyn CacheStore>,
    config: CacheConfig,
    clock: Arc<dyn Clock>,
    inflight: Mutex<HashMap<String, Arc<Flight<T>>>>,
    permits: Arc<Semaphore>,
}

impl<T> Cache<T>
where
    T: Clone + Send + Sync + 'static,
{
    /// Create a memory-backed cache with the default configuration.
    pub fn memory() -> Self {
        Self::memory_with(CacheConfig::default())
    }

    /// Create a memory-backed cache with an explicit configuration.
    pub fn memory_with(config: CacheConfig) -> Self {
        let store = MemoryCacheStore::new(config.max_entries);
        Self::with_store(Arc::new(store), config)
    }

    /// Create a cache backed by an application-provided store.
    pub fn with_store(store: Arc<dyn CacheStore>, config: CacheConfig) -> Self {
        let permits = Arc::new(Semaphore::new(config.max_inflight_loaders));
        Self {
            inner: Arc::new(Inner {
                store,
                config,
                clock: Arc::new(SystemClock::new()),
                inflight: Mutex::new(HashMap::new()),
                permits,
            }),
        }
    }

    /// Replace the clock used for TTL and stale decisions.
    ///
    /// This consumes the handle and resets the in-flight map. Configure the
    /// clock before sharing the cache between tasks.
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        let store = Arc::clone(&self.inner.store);
        let config = self.inner.config.clone();
        let permits = Arc::new(Semaphore::new(config.max_inflight_loaders));
        Self {
            inner: Arc::new(Inner {
                store,
                config,
                clock,
                inflight: Mutex::new(HashMap::new()),
                permits,
            }),
        }
    }

    /// Create a Redis-backed cache.
    ///
    /// The Redis store uses the same `max_entries` and stale window as the
    /// configuration. Pair it with the default [`SystemClock`] because Redis
    /// applies native expiry against real time.
    #[cfg(feature = "redis")]
    pub fn redis(connection: crate::ConnectionManager, config: CacheConfig) -> Self {
        let store = crate::RedisCacheStore::new(connection, config.max_entries);
        Self::with_store(Arc::new(store), config)
    }

    /// Remove one key.
    pub async fn delete(&self, key: &str) -> CacheResult<()> {
        self.inner.store.delete(key).await
    }

    /// Remove every key carrying the exact tag.
    pub async fn invalidate_tag(&self, tag: &str) -> CacheResult<()> {
        self.inner.store.invalidate_tag(tag).await
    }

    /// Remove every key whose name starts with `prefix`.
    pub async fn invalidate_prefix(&self, prefix: &str) -> CacheResult<()> {
        self.inner.store.invalidate_prefix(prefix).await
    }
}

impl<T> Cache<T>
where
    T: Serialize + DeserializeOwned + Clone + Send + Sync + 'static,
{
    /// Read a fresh value.
    ///
    /// Stale entries are not returned by `get`; they remain available to the
    /// loading methods until the stale window ends.
    pub async fn get(&self, key: &str) -> CacheResult<Option<T>> {
        match self.lookup(key).await? {
            Lookup::Fresh(value) => Ok(Some(value)),
            Lookup::Stale(_) | Lookup::Miss => Ok(None),
        }
    }

    /// Store a value with the configured default TTL and no tags.
    pub async fn set(&self, key: &str, value: T) -> CacheResult<()> {
        let options = SetOptions::new(self.inner.config.ttl);
        self.set_with(key, value, options).await
    }

    /// Store a value with the configured default TTL and exact tags.
    pub async fn set_tagged(&self, key: &str, value: T, tags: &[&str]) -> CacheResult<()> {
        let options = self.default_options(tags);
        self.set_with(key, value, options).await
    }

    /// Store a value with explicit TTL and tag options.
    pub async fn set_with(&self, key: &str, value: T, options: SetOptions) -> CacheResult<()> {
        let record = self.build_record(&value, &options)?;
        self.inner.store.set(key, record).await
    }

    /// Load a value, coalescing concurrent loaders for the same key.
    ///
    /// A fresh entry is returned without calling `loader`. Expired or missing
    /// entries are loaded synchronously by one caller while other callers wait
    /// for that load. If the loader fails and a stale value is still inside the
    /// stale window, the stale value is returned when
    /// [`CacheConfig::serve_stale_on_error`] is enabled.
    ///
    /// The loader receives the configured default TTL and the supplied tags
    /// for its successful write. If callers with different options coalesce,
    /// the leader's options win.
    pub async fn get_or_load<F, Fut>(&self, key: &str, tags: &[&str], loader: F) -> CacheResult<T>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = CacheResult<T>> + Send,
    {
        let options = self.default_options(tags);
        self.get_or_load_with(key, options, loader).await
    }

    /// Like [`get_or_load`](Self::get_or_load) with explicit write options.
    pub async fn get_or_load_with<F, Fut>(
        &self,
        key: &str,
        options: SetOptions,
        loader: F,
    ) -> CacheResult<T>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = CacheResult<T>> + Send,
    {
        let fallback = match self.lookup(key).await? {
            Lookup::Fresh(value) => return Ok(value),
            Lookup::Stale(value) => Some(value),
            Lookup::Miss => None,
        };
        match self.load_coalesced(key, options, loader).await {
            Ok(value) => Ok(value),
            Err(error) => match fallback {
                Some(stale) if self.inner.config.serve_stale_on_error => Ok(stale),
                _ => Err(error),
            },
        }
    }

    /// Load a value through an opt-in Redis-backed distributed singleflight.
    ///
    /// The local [`Cache`] keeps its existing freshness, stale-window, and
    /// stale-fallback policy. A missing or stale entry is filled by one leader
    /// across cooperating instances using [`crate::RedisSingleflight`]. The leader
    /// writes the cache entry only while it still holds the distributed lease;
    /// the lease check and the complete cache write run in one atomic Redis
    /// script. Followers receive the leader's committed result and do not write
    /// the cache themselves.
    ///
    /// The cache must be backed by a [`crate::RedisCacheStore`] that points at the
    /// same Redis database as `singleflight`. Other stores fail closed with an
    /// error before a loader runs. This method does not change
    /// [`Cache::get_or_load`]'s process-local behavior.
    #[cfg(feature = "redis")]
    pub async fn get_or_load_distributed<F, Fut>(
        &self,
        singleflight: &crate::RedisSingleflight,
        key: &str,
        tags: &[&str],
        loader: F,
    ) -> CacheResult<T>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = CacheResult<T>> + Send,
    {
        let options = self.default_options(tags);
        self.get_or_load_distributed_with(singleflight, key, options, loader)
            .await
    }

    /// Like [`get_or_load_distributed`](Self::get_or_load_distributed) with
    /// explicit write options.
    #[cfg(feature = "redis")]
    pub async fn get_or_load_distributed_with<F, Fut>(
        &self,
        singleflight: &crate::RedisSingleflight,
        key: &str,
        options: SetOptions,
        loader: F,
    ) -> CacheResult<T>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = CacheResult<T>> + Send,
    {
        let Some(store) = self.inner.store.as_redis_cache_store() else {
            return Err(CacheError::new(
                "distributed cache fill requires a Redis cache store",
            ));
        };
        let store = store.clone();
        let fallback = match self.lookup(key).await? {
            Lookup::Fresh(value) => return Ok(value),
            Lookup::Stale(value) => Some(value),
            Lookup::Miss => None,
        };
        match self
            .distributed_load(singleflight, store, key, options, loader)
            .await
        {
            Ok(value) => Ok(value),
            Err(error) => match fallback {
                Some(stale) if self.inner.config.serve_stale_on_error => Ok(stale),
                _ => Err(error),
            },
        }
    }

    #[cfg(feature = "redis")]
    async fn distributed_load<F, Fut>(
        &self,
        singleflight: &crate::RedisSingleflight,
        store: crate::RedisCacheStore,
        key: &str,
        options: SetOptions,
        loader: F,
    ) -> CacheResult<T>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = CacheResult<T>> + Send,
    {
        let key_owned = key.to_owned();
        singleflight
            .get_or_load_with_leader_hook(key, loader, move |leader, value| {
                let record = self.build_record(value, &options)?;
                let store = store.clone();
                let key = key_owned.clone();
                Ok(async move {
                    if store
                        .set_if_leader(&key, record, leader.lock_key(), leader.fencing_token())
                        .await?
                    {
                        Ok(())
                    } else {
                        Err(CacheError::lease_lost())
                    }
                })
            })
            .await
    }

    /// Load a value using stale-while-revalidate semantics.
    ///
    /// Fresh entries are returned immediately. A stale entry is returned
    /// immediately while one background refresh runs for that key. The refresh
    /// is skipped when a load is already in flight, when the loader limit is
    /// reached, or when no Tokio runtime is available. Missing or fully expired
    /// entries fall back to the coalesced synchronous load used by
    /// [`get_or_load`](Self::get_or_load).
    ///
    /// The loader must be `'static` because a stale hit moves it to a
    /// background task. Background loader failures are retained by the
    /// coalescing state for any caller that joined the load; stale callers
    /// already received the stale value and keep it until the stale window
    /// ends.
    pub async fn get_or_load_swr<F, Fut>(
        &self,
        key: &str,
        tags: &[&str],
        loader: F,
    ) -> CacheResult<T>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = CacheResult<T>> + Send + 'static,
    {
        let options = self.default_options(tags);
        self.get_or_load_swr_with(key, options, loader).await
    }

    /// Like [`get_or_load_swr`](Self::get_or_load_swr) with explicit write
    /// options.
    pub async fn get_or_load_swr_with<F, Fut>(
        &self,
        key: &str,
        options: SetOptions,
        loader: F,
    ) -> CacheResult<T>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = CacheResult<T>> + Send + 'static,
    {
        match self.lookup(key).await? {
            Lookup::Fresh(value) => Ok(value),
            Lookup::Miss => self.get_or_load_with(key, options, loader).await,
            Lookup::Stale(stale) => {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    match self.inner.start_load(key) {
                        Start::Started { flight, permit } => {
                            let inner = Arc::clone(&self.inner);
                            let key_owned = key.to_owned();
                            // Build the guard before spawning so a task dropped
                            // before its first poll still wakes any followers.
                            let guard =
                                LeaderGuard::new(Arc::clone(&inner), key_owned.clone(), flight);
                            handle.spawn(async move {
                                let outcome = match loader().await {
                                    Ok(value) => {
                                        if let Ok(record) = record_for(
                                            &value,
                                            &options,
                                            now_ms(inner.clock.as_ref()),
                                            inner.config.stale_while_revalidate,
                                        ) {
                                            let _ = inner.store.set(&key_owned, record).await;
                                        }
                                        Ok(value)
                                    }
                                    Err(error) => Err(error),
                                };
                                guard.finish(outcome);
                                drop(permit);
                            });
                        }
                        Start::Existing(_) | Start::Overloaded => {}
                    }
                }
                Ok(stale)
            }
        }
    }

    async fn lookup(&self, key: &str) -> CacheResult<Lookup<T>> {
        let Some(record) = self.inner.store.get(key).await? else {
            return Ok(Lookup::Miss);
        };
        let now = now_ms(self.inner.clock.as_ref());
        if now >= record.stale_until_ms {
            let _ = self.inner.store.delete(key).await;
            return Ok(Lookup::Miss);
        }
        let Ok(value) = serde_json::from_str::<T>(&record.payload) else {
            let _ = self.inner.store.delete(key).await;
            return Ok(Lookup::Miss);
        };
        if now < record.expires_at_ms {
            Ok(Lookup::Fresh(value))
        } else {
            Ok(Lookup::Stale(value))
        }
    }

    async fn load_coalesced<F, Fut>(
        &self,
        key: &str,
        options: SetOptions,
        loader: F,
    ) -> CacheResult<T>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = CacheResult<T>> + Send,
    {
        match self.inner.start_load(key) {
            Start::Existing(flight) => flight.wait().await,
            Start::Overloaded => Err(CacheError::overloaded()),
            Start::Started { flight, permit } => {
                let guard = LeaderGuard::new(Arc::clone(&self.inner), key.to_owned(), flight);
                let outcome = match loader().await {
                    Ok(value) => {
                        if let Ok(record) = self.build_record(&value, &options) {
                            let _ = self.inner.store.set(key, record).await;
                        }
                        Ok(value)
                    }
                    Err(error) => Err(error),
                };
                guard.finish(outcome.clone());
                drop(permit);
                outcome
            }
        }
    }

    fn default_options(&self, tags: &[&str]) -> SetOptions {
        SetOptions::new(self.inner.config.ttl).tags(tags.iter().map(|tag| (*tag).to_owned()))
    }

    fn build_record(&self, value: &T, options: &SetOptions) -> CacheResult<CacheRecord> {
        record_for(
            value,
            options,
            now_ms(self.inner.clock.as_ref()),
            self.inner.config.stale_while_revalidate,
        )
    }
}

enum Lookup<T> {
    Miss,
    Fresh(T),
    Stale(T),
}

fn record_for<T>(
    value: &T,
    options: &SetOptions,
    now_ms: u64,
    stale_window: Duration,
) -> CacheResult<CacheRecord>
where
    T: Serialize,
{
    let payload = serde_json::to_string(value)
        .map_err(|_| CacheError::new("cache value could not be serialized"))?;
    let expires_at_ms = now_ms.saturating_add(duration_millis(options.ttl));
    let stale_until_ms = expires_at_ms.saturating_add(duration_millis(stale_window));
    Ok(CacheRecord {
        payload,
        expires_at_ms,
        stale_until_ms,
        tags: options.tags.clone(),
    })
}

fn unix_millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn duration_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn now_ms(clock: &dyn Clock) -> u64 {
    unix_millis(clock.now())
}

struct Flight<T>
where
    T: Clone + Send + Sync + 'static,
{
    result: watch::Sender<Option<Arc<CacheResult<T>>>>,
}

impl<T> Flight<T>
where
    T: Clone + Send + Sync + 'static,
{
    fn new() -> Self {
        let (result, _) = watch::channel(None);
        Self { result }
    }

    fn complete(&self, outcome: CacheResult<T>) {
        self.result.send_replace(Some(Arc::new(outcome)));
    }

    async fn wait(&self) -> CacheResult<T> {
        let mut receiver = self.result.subscribe();
        loop {
            let current = receiver.borrow_and_update().clone();
            if let Some(outcome) = current {
                return match outcome.as_ref() {
                    Ok(value) => Ok(value.clone()),
                    Err(error) => Err(error.clone()),
                };
            }
            if receiver.changed().await.is_err() {
                return Err(CacheError::cancelled());
            }
        }
    }
}

enum Start<T>
where
    T: Clone + Send + Sync + 'static,
{
    Existing(Arc<Flight<T>>),
    Started {
        flight: Arc<Flight<T>>,
        permit: OwnedSemaphorePermit,
    },
    Overloaded,
}

impl<T> Inner<T>
where
    T: Clone + Send + Sync + 'static,
{
    fn inflight(&self) -> MutexGuard<'_, HashMap<String, Arc<Flight<T>>>> {
        self.inflight
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn start_load(&self, key: &str) -> Start<T> {
        if let Some(flight) = self.inflight().get(key) {
            return Start::Existing(Arc::clone(flight));
        }
        let permit = match Arc::clone(&self.permits).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                if let Some(flight) = self.inflight().get(key) {
                    return Start::Existing(Arc::clone(flight));
                }
                return Start::Overloaded;
            }
        };
        let flight = Arc::new(Flight::new());
        let mut inflight = self.inflight();
        if let Some(existing) = inflight.get(key) {
            return Start::Existing(Arc::clone(existing));
        }
        inflight.insert(key.to_owned(), Arc::clone(&flight));
        Start::Started { flight, permit }
    }

    fn remove_flight(&self, key: &str, flight: &Arc<Flight<T>>) {
        let mut inflight = self.inflight();
        if inflight
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, flight))
        {
            inflight.remove(key);
        }
    }
}

struct LeaderGuard<T>
where
    T: Clone + Send + Sync + 'static,
{
    inner: Arc<Inner<T>>,
    flight: Arc<Flight<T>>,
    key: String,
    finished: bool,
}

impl<T> LeaderGuard<T>
where
    T: Clone + Send + Sync + 'static,
{
    fn new(inner: Arc<Inner<T>>, key: String, flight: Arc<Flight<T>>) -> Self {
        Self {
            inner,
            flight,
            key,
            finished: false,
        }
    }

    fn finish(mut self, outcome: CacheResult<T>) {
        self.finished = true;
        self.flight.complete(outcome);
        self.inner.remove_flight(&self.key, &self.flight);
    }
}

impl<T> Drop for LeaderGuard<T>
where
    T: Clone + Send + Sync + 'static,
{
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.flight.complete(Err(CacheError::cancelled()));
        self.inner.remove_flight(&self.key, &self.flight);
    }
}
