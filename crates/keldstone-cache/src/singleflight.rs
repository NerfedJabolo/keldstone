//! Opt-in distributed singleflight coordination for Redis-backed caches.
//!
//! The types in this module are deliberately separate from [`crate::Cache`]'s
//! process-local coalescing. They add a leader election and lease layer that
//! works across processes sharing one Redis database. Every key has its own
//! lock and result record; a single prefix-scoped counter supplies fencing
//! tokens for all keys.
//!
//! # Protocol
//!
//! * **Acquire.** A Lua script returns an existing lock, or increments the
//!   fencing counter, stores the new token in the lock with `PX` and returns
//!   the token. Acquisition is atomic, so at most one current lock holder
//!   exists per key.
//! * **Renew.** A leader either renews its own token (`PEXPIRE` after a compare)
//!   or loses it. [`RedisSingleflight::get_or_load`] starts a background
//!   heartbeat so live leaders keep the lease while their loader runs.
//! * **Commit.** A successful outcome, or a loader failure, is published with a
//!   Lua script that verifies the lock still holds the leader's token, stores a
//!   token-stamped result with `PX`, and releases the lock. A leader that lost
//!   the lease cannot publish and cannot overwrite a newer result.
//! * **Release.** Explicit release and renewal compare the full token. Dropping
//!   a lease performs a best-effort compare-and-delete; the TTL is the
//!   authoritative recovery path. A stale token can never remove a newer lock.
//! * **Follow.** A follower snapshots the lock and result with one `MGET`,
//!   accepts only a result whose token is at least the lock generation it
//!   joined, and sleeps a bounded poll interval between snapshots. It becomes
//!   the new leader if the lock disappears without a matching result.
//!
//! # Limits
//!
//! The lease protects publication, not side effects. A loader that runs longer
//! than its lease without a live heartbeat may continue executing after the
//! lease expires, but its result is rejected. Loaders should be idempotent or
//! free of external side effects. Redis Cluster is not supported because the
//! scripts address keys outside one slot; use a standalone Redis database and
//! do not evict the fencing key. The fencing counter is persistent and must not
//! be deleted or reset while old tokens may still be recognized.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use redis::aio::ConnectionManager;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::{CacheError, CacheResult};

const DEFAULT_LEASE_TTL: Duration = Duration::from_secs(15);
const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(25);
const DEFAULT_RESULT_TTL: Duration = Duration::from_secs(60);

const ACQUIRE_SCRIPT: &str = r#"
local current = redis.call('GET', KEYS[1])
if current then
  return {'0', current}
end
local token = redis.call('INCR', KEYS[2])
redis.call('SET', KEYS[1], tostring(token), 'PX', ARGV[1])
return {'1', tostring(token)}
"#;

const RENEW_SCRIPT: &str = r#"
if redis.call('GET', KEYS[1]) ~= ARGV[1] then
  return 0
end
redis.call('PEXPIRE', KEYS[1], ARGV[2])
return 1
"#;

const RELEASE_SCRIPT: &str = r#"
if redis.call('GET', KEYS[1]) ~= ARGV[1] then
  return 0
end
redis.call('DEL', KEYS[1])
return 1
"#;

const COMMIT_SCRIPT: &str = r#"
if redis.call('GET', KEYS[1]) ~= ARGV[1] then
  return 0
end
redis.call('SET', KEYS[2], ARGV[2], 'PX', ARGV[3])
redis.call('DEL', KEYS[1])
return 1
"#;

/// Policy for [`RedisSingleflight`].
///
/// Durations are clamped to at least one millisecond. `wait_timeout` bounds how
/// long a follower waits before it returns [`CacheError::timed_out`]. It should
/// exceed `lease_ttl` if callers should be able to take over from a crashed
/// leader. `result_ttl` bounds how long a committed result remains readable for
/// followers; it should exceed `wait_timeout`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedisSingleflightConfig {
    lease_ttl: Duration,
    wait_timeout: Duration,
    poll_interval: Duration,
    result_ttl: Duration,
}

impl RedisSingleflightConfig {
    /// Create a configuration with the given leader lease TTL.
    ///
    /// `wait_timeout` defaults to 30 seconds, `poll_interval` to 25
    /// milliseconds, and `result_ttl` to 60 seconds.
    pub fn new(lease_ttl: Duration) -> Self {
        Self {
            lease_ttl: non_zero(lease_ttl),
            wait_timeout: DEFAULT_WAIT_TIMEOUT,
            poll_interval: DEFAULT_POLL_INTERVAL,
            result_ttl: DEFAULT_RESULT_TTL,
        }
    }

    /// Replace the leader lease TTL.
    ///
    /// [`RedisSingleflight::get_or_load`] renews the lease every third of this
    /// duration while the loader runs. Crash recovery is bounded by this TTL.
    pub fn lease_ttl(mut self, lease_ttl: Duration) -> Self {
        self.lease_ttl = non_zero(lease_ttl);
        self
    }

    /// Bound how long a follower waits for another instance before failing.
    pub fn wait_timeout(mut self, wait_timeout: Duration) -> Self {
        self.wait_timeout = non_zero(wait_timeout);
        self
    }

    /// Set the interval between follower snapshots.
    ///
    /// This is the minimum delay between leader checks, so a waiting caller
    /// never spins without yielding. Values below one millisecond are raised.
    pub fn poll_interval(mut self, poll_interval: Duration) -> Self {
        self.poll_interval = non_zero(poll_interval);
        self
    }

    /// Set how long committed outcomes remain readable for waiting followers.
    pub fn result_ttl(mut self, result_ttl: Duration) -> Self {
        self.result_ttl = non_zero(result_ttl);
        self
    }
}

impl Default for RedisSingleflightConfig {
    fn default() -> Self {
        Self::new(DEFAULT_LEASE_TTL)
    }
}

/// A Redis-backed distributed singleflight coordinator.
///
/// The coordinator is cheap to clone and holds only a connection manager, a
/// namespace prefix, and a policy. All instances of the same deployment that
/// use the same Redis database and prefix participate in the same leader
/// election. The default prefix is `keldstone:`.
///
/// Existing [`crate::Cache`] handles keep their process-local singleflight and
/// are unchanged. Use [`crate::Cache::get_or_load_distributed`] to combine this
/// coordinator with a Redis-backed cache, or call [`RedisSingleflight::get_or_load`]
/// directly as a fenced fill primitive.
///
/// # Key layout
///
/// Under `{prefix}`:
///
/// * `singleflight:fence` — persistent monotonic token counter.
/// * `singleflight:{key}:lock` — current leader token with a TTL.
/// * `singleflight:{key}:result` — token-stamped outcome with a TTL.
///
/// Keys are not hashed; swapping suffixes cannot collide with another key's
/// lock or result because every generated name ends with one of three suffixes
/// and no suffix is a suffix of another.
#[derive(Clone)]
pub struct RedisSingleflight {
    connection: ConnectionManager,
    prefix: String,
    config: RedisSingleflightConfig,
}

impl RedisSingleflight {
    /// Wrap an existing Redis connection manager.
    pub fn new(connection: ConnectionManager, config: RedisSingleflightConfig) -> Self {
        Self {
            connection,
            prefix: "keldstone:".to_owned(),
            config,
        }
    }

    /// Connect to a Redis URL with a default connection manager.
    ///
    /// The helper uses a default [`ConnectionManager`] without dependency-level
    /// TLS features; use [`RedisSingleflight::new`] for application-owned
    /// connections or custom Redis options.
    pub async fn connect(url: &str, config: RedisSingleflightConfig) -> CacheResult<Self> {
        let client = redis::Client::open(url).map_err(|_| CacheError::backend("connect"))?;
        let connection = ConnectionManager::new(client)
            .await
            .map_err(|_| CacheError::backend("connect"))?;
        Ok(Self::new(connection, config))
    }

    /// Change the coordinator namespace prefix. The prefix always ends with `:`.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        self.prefix = if prefix.is_empty() {
            "keldstone:".to_owned()
        } else if prefix.ends_with(':') {
            prefix
        } else {
            format!("{prefix}:")
        };
        self
    }

    fn fence_key(&self) -> String {
        format!("{}singleflight:fence", self.prefix)
    }

    fn lock_key(&self, key: &str) -> String {
        format!("{}singleflight:{key}:lock", self.prefix)
    }

    fn result_key(&self, key: &str) -> String {
        format!("{}singleflight:{key}:result", self.prefix)
    }

    /// Attempt to acquire leadership for `key` without running a loader.
    ///
    /// This is the explicit leader/lease entry point for advanced callers that
    /// want to compose their own work. Returns `None` when another live leader
    /// holds the key. The returned lease does not start a background heartbeat;
    /// renew it explicitly while working, or use
    /// [`RedisSingleflight::get_or_load`], which renews automatically.
    ///
    /// A lease that is dropped without a successful release expires after the
    /// configured `lease_ttl`; its `Drop` also makes a best-effort release.
    pub async fn try_acquire(&self, key: &str) -> CacheResult<Option<SingleflightLease>> {
        match self.acquire(key).await? {
            AcquireOutcome::Acquired(token) => Ok(Some(self.leader_lease(key, token, false))),
            AcquireOutcome::Held(_) => Ok(None),
        }
    }

    /// Run one leader's `loader` across cooperating instances for `key`.
    ///
    /// The caller that acquires the leader lease runs `loader` while a
    /// background task renews the lease. Followers wait, bounded by
    /// `wait_timeout`, for the leader's token-stamped result. A loader error is
    /// published to followers that joined the same generation; a later call
    /// starts a new generation. If the leader is cancelled and dropped, its
    /// lease is released best-effort and followers take over. Stale leaders
    /// cannot publish a result after losing the lease.
    ///
    /// `T` must be JSON-serializable so followers can receive the leader's
    /// value. The loader itself is not re-executed by a follower that receives
    /// a committed result.
    pub async fn get_or_load<T, F, Fut>(&self, key: &str, loader: F) -> CacheResult<T>
    where
        T: Serialize + DeserializeOwned + Send + 'static,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = CacheResult<T>> + Send,
    {
        self.get_or_load_with_leader_hook(key, loader, |_, _| {
            Ok(std::future::ready(Ok::<(), CacheError>(())))
        })
        .await
    }

    pub(crate) async fn get_or_load_with_leader_hook<T, F, Fut, H, HFut>(
        &self,
        key: &str,
        loader: F,
        leader_hook: H,
    ) -> CacheResult<T>
    where
        T: Serialize + DeserializeOwned + Send + 'static,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = CacheResult<T>> + Send,
        H: FnOnce(FillLeader, &T) -> CacheResult<HFut> + Send,
        HFut: Future<Output = CacheResult<()>> + Send,
    {
        let mut loader = Some(loader);
        let mut leader_hook = Some(leader_hook);
        let mut observed = match self.acquire(key).await? {
            AcquireOutcome::Acquired(token) => {
                let lease = self.leader_lease(key, token, true);
                return self
                    .lead(
                        lease,
                        loader.take().expect("loader is only used by a leader"),
                        leader_hook
                            .take()
                            .expect("leader hook is only used by a leader"),
                    )
                    .await;
            }
            AcquireOutcome::Held(token) => token,
        };

        let started = Instant::now();
        loop {
            if started.elapsed() >= self.config.wait_timeout {
                return Err(CacheError::timed_out());
            }

            let (lock, result) = self.probe(key).await?;
            if let Some(raw) = result {
                let record = parse_fill_record(&raw)?;
                if record.fencing_token >= observed {
                    return outcome_from_record(record);
                }
            }

            match lock {
                Some(token) => {
                    observed = observed.max(token);
                }
                None => match self.acquire(key).await? {
                    AcquireOutcome::Acquired(token) => {
                        let lease = self.leader_lease(key, token, true);
                        return self
                            .lead(
                                lease,
                                loader.take().expect("loader is only used by a leader"),
                                leader_hook
                                    .take()
                                    .expect("leader hook is only used by a leader"),
                            )
                            .await;
                    }
                    AcquireOutcome::Held(token) => {
                        observed = observed.max(token);
                    }
                },
            }

            let waited = started.elapsed();
            let Some(remaining) = self.config.wait_timeout.checked_sub(waited) else {
                return Err(CacheError::timed_out());
            };
            tokio::time::sleep(self.config.poll_interval.min(remaining)).await;
        }
    }

    async fn lead<T, F, Fut, H, HFut>(
        &self,
        lease: SingleflightLease,
        loader: F,
        leader_hook: H,
    ) -> CacheResult<T>
    where
        T: Serialize + DeserializeOwned + Send + 'static,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = CacheResult<T>> + Send,
        H: FnOnce(FillLeader, &T) -> CacheResult<HFut> + Send,
        HFut: Future<Output = CacheResult<()>> + Send,
    {
        let value = match loader().await {
            Ok(value) => value,
            Err(error) => {
                let _ = lease.fail(&error).await;
                return Err(error);
            }
        };

        let leader = FillLeader {
            fencing_token: lease.fencing_token,
            lock_key: lease.lock_key.clone(),
        };
        let hook = match leader_hook(leader, &value) {
            Ok(hook) => hook,
            Err(error) => {
                let _ = lease.fail(&error).await;
                return Err(error);
            }
        };
        if let Err(error) = hook.await {
            let _ = lease.fail(&error).await;
            return Err(error);
        }

        if lease.complete(&value).await? {
            Ok(value)
        } else {
            Err(CacheError::lease_lost())
        }
    }

    async fn acquire(&self, key: &str) -> CacheResult<AcquireOutcome> {
        let mut connection = self.connection.clone();
        let lock_key = self.lock_key(key);
        let fence_key = self.fence_key();
        let ttl_ms = millis(self.config.lease_ttl);
        let values: Vec<String> = redis::cmd("EVAL")
            .arg(ACQUIRE_SCRIPT)
            .arg(2)
            .arg(&lock_key)
            .arg(&fence_key)
            .arg(ttl_ms)
            .query_async(&mut connection)
            .await
            .map_err(|_| CacheError::backend("singleflight acquire"))?;
        if values.len() != 2 {
            return Err(CacheError::backend("singleflight acquire"));
        }
        let token = values[1]
            .parse::<u64>()
            .map_err(|_| CacheError::backend("singleflight acquire"))?;
        match values[0].as_str() {
            "1" => Ok(AcquireOutcome::Acquired(token)),
            "0" => Ok(AcquireOutcome::Held(token)),
            _ => Err(CacheError::backend("singleflight acquire")),
        }
    }

    async fn probe(&self, key: &str) -> CacheResult<(Option<u64>, Option<String>)> {
        let mut connection = self.connection.clone();
        let lock_key = self.lock_key(key);
        let result_key = self.result_key(key);
        let values: Vec<Option<String>> = redis::cmd("MGET")
            .arg(&lock_key)
            .arg(&result_key)
            .query_async(&mut connection)
            .await
            .map_err(|_| CacheError::backend("singleflight probe"))?;
        if values.len() != 2 {
            return Err(CacheError::backend("singleflight probe"));
        }
        let lock = match values[0].as_deref() {
            Some(raw) => Some(
                raw.parse::<u64>()
                    .map_err(|_| CacheError::backend("singleflight probe"))?,
            ),
            None => None,
        };
        Ok((lock, values[1].clone()))
    }

    fn leader_lease(&self, key: &str, token: u64, heartbeat: bool) -> SingleflightLease {
        let mut lease = SingleflightLease {
            connection: self.connection.clone(),
            key: key.to_owned(),
            lock_key: self.lock_key(key),
            result_key: self.result_key(key),
            fencing_token: token,
            lease_ttl: self.config.lease_ttl,
            result_ttl: self.config.result_ttl,
            heartbeat: None,
            finished: false,
        };
        if heartbeat {
            lease.start_heartbeat();
        }
        lease
    }
}

enum AcquireOutcome {
    Acquired(u64),
    Held(u64),
}

#[derive(Debug, Serialize, Deserialize)]
struct FillRecord {
    fencing_token: u64,
    outcome: FillOutcome,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
enum FillOutcome {
    Value(String),
    Error(String),
}

fn parse_fill_record(raw: &str) -> CacheResult<FillRecord> {
    serde_json::from_str(raw).map_err(|_| CacheError::new("cache fill result could not be decoded"))
}

fn outcome_from_record<T>(record: FillRecord) -> CacheResult<T>
where
    T: DeserializeOwned,
{
    match record.outcome {
        FillOutcome::Value(payload) => serde_json::from_str(&payload)
            .map_err(|_| CacheError::new("cache fill result could not be decoded")),
        FillOutcome::Error(message) => Err(CacheError::new(message)),
    }
}

/// Leadership for one distributed fill attempt.
///
/// A lease binds a fencing token to one key. Acquiring it is atomic across
/// instances. Renew, commit, and release compare the token first, so a stale
/// handle cannot extend, publish over, or remove a newer leader's state.
///
/// Leases acquired through [`RedisSingleflight::try_acquire`] are not renewed
/// automatically. Call [`SingleflightLease::renew`] while working, or use
/// [`RedisSingleflight::get_or_load`], whose leases renew themselves.
pub struct SingleflightLease {
    connection: ConnectionManager,
    key: String,
    lock_key: String,
    result_key: String,
    fencing_token: u64,
    lease_ttl: Duration,
    result_ttl: Duration,
    heartbeat: Option<JoinHandle<()>>,
    finished: bool,
}

impl SingleflightLease {
    /// Key this lease coordinates.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Fencing token for this fill generation.
    ///
    /// Tokens come from one monotonic counter shared by the coordinator prefix.
    /// They are unique across keys and may have gaps.
    pub fn fencing_token(&self) -> u64 {
        self.fencing_token
    }

    /// Extend this lease if it is still current.
    ///
    /// Returns `Ok(false)` when the lock expired or another leader acquired it.
    /// A successful renewal keeps the same fencing token.
    pub async fn renew(&mut self, ttl: Duration) -> CacheResult<bool> {
        let ttl = non_zero(ttl);
        let mut connection = self.connection.clone();
        let renewed: i64 = redis::cmd("EVAL")
            .arg(RENEW_SCRIPT)
            .arg(1)
            .arg(&self.lock_key)
            .arg(self.fencing_token.to_string())
            .arg(millis(ttl))
            .query_async(&mut connection)
            .await
            .map_err(|_| CacheError::backend("singleflight renew"))?;
        if renewed == 1 {
            self.lease_ttl = ttl;
            Ok(true)
        } else if renewed == 0 {
            self.finished = true;
            Ok(false)
        } else {
            Err(CacheError::backend("singleflight renew"))
        }
    }

    /// Publish `value` as the fill result and release the lease.
    ///
    /// Returns `Ok(true)` when the result was published. Returns `Ok(false)`
    /// when the lease had already expired or another leader held the lock;
    /// nothing is written in that case. The result includes the fencing token
    /// and is retained for the configured `result_ttl`.
    pub async fn complete<T>(self, value: &T) -> CacheResult<bool>
    where
        T: Serialize + ?Sized,
    {
        let payload = serde_json::to_string(value)
            .map_err(|_| CacheError::new("cache value could not be serialized"))?;
        self.commit(FillOutcome::Value(payload)).await
    }

    /// Publish a failure for followers and release the lease.
    ///
    /// Followers that joined this generation receive the error message.
    /// Returns `Ok(false)` when the lease was already lost, in which case
    /// nothing is published.
    pub async fn fail(self, error: &CacheError) -> CacheResult<bool> {
        self.commit(FillOutcome::Error(error.to_string())).await
    }

    /// Release the lease without publishing a result.
    ///
    /// Returns `Ok(true)` only when this handle removed the current lock.
    /// Expired or stale handles return `Ok(false)` and never delete a newer
    /// leader's lock.
    pub async fn release(mut self) -> CacheResult<bool> {
        self.stop_heartbeat();
        let mut connection = self.connection.clone();
        let released: i64 = redis::cmd("EVAL")
            .arg(RELEASE_SCRIPT)
            .arg(1)
            .arg(&self.lock_key)
            .arg(self.fencing_token.to_string())
            .query_async(&mut connection)
            .await
            .map_err(|_| CacheError::backend("singleflight release"))?;
        match released {
            0 => {
                self.finished = true;
                Ok(false)
            }
            1 => {
                self.finished = true;
                Ok(true)
            }
            _ => Err(CacheError::backend("singleflight release")),
        }
    }

    async fn commit(mut self, outcome: FillOutcome) -> CacheResult<bool> {
        let payload = serde_json::to_string(&FillRecord {
            fencing_token: self.fencing_token,
            outcome,
        })
        .map_err(|_| CacheError::new("cache fill result could not be serialized"))?;
        self.stop_heartbeat();
        let mut connection = self.connection.clone();
        let committed: i64 = redis::cmd("EVAL")
            .arg(COMMIT_SCRIPT)
            .arg(2)
            .arg(&self.lock_key)
            .arg(&self.result_key)
            .arg(self.fencing_token.to_string())
            .arg(&payload)
            .arg(millis(self.result_ttl))
            .query_async(&mut connection)
            .await
            .map_err(|_| CacheError::backend("singleflight commit"))?;
        match committed {
            0 => {
                self.finished = true;
                Ok(false)
            }
            1 => {
                self.finished = true;
                Ok(true)
            }
            _ => Err(CacheError::backend("singleflight commit")),
        }
    }

    fn start_heartbeat(&mut self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut connection = self.connection.clone();
        let lock_key = self.lock_key.clone();
        let token = self.fencing_token.to_string();
        let ttl_ms = millis(self.lease_ttl);
        let period = non_zero(self.lease_ttl / 3);
        self.heartbeat = Some(handle.spawn(async move {
            let mut interval = tokio::time::interval(period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await;
            loop {
                interval.tick().await;
                let renewed: Result<i64, _> = redis::cmd("EVAL")
                    .arg(RENEW_SCRIPT)
                    .arg(1)
                    .arg(&lock_key)
                    .arg(&token)
                    .arg(ttl_ms)
                    .query_async(&mut connection)
                    .await;
                if !matches!(renewed, Ok(1)) {
                    break;
                }
            }
        }));
    }

    fn stop_heartbeat(&mut self) {
        if let Some(handle) = self.heartbeat.take() {
            handle.abort();
        }
    }
}

impl Drop for SingleflightLease {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.stop_heartbeat();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut connection = self.connection.clone();
        let lock_key = self.lock_key.clone();
        let token = self.fencing_token.to_string();
        handle.spawn(async move {
            let _: Result<i64, _> = redis::cmd("EVAL")
                .arg(RELEASE_SCRIPT)
                .arg(1)
                .arg(&lock_key)
                .arg(&token)
                .query_async(&mut connection)
                .await;
        });
    }
}

impl fmt::Debug for SingleflightLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SingleflightLease")
            .field("key", &self.key)
            .field("fencing_token", &self.fencing_token)
            .finish_non_exhaustive()
    }
}

/// Leader identity passed to the internal cache-write hook.
pub(crate) struct FillLeader {
    fencing_token: u64,
    lock_key: String,
}

impl FillLeader {
    pub(crate) fn fencing_token(&self) -> u64 {
        self.fencing_token
    }

    pub(crate) fn lock_key(&self) -> &str {
        &self.lock_key
    }
}

fn non_zero(duration: Duration) -> Duration {
    duration.max(Duration::from_millis(1))
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis())
        .unwrap_or(i64::MAX)
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CacheStore;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unix_millis() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }

    fn live_prefix(label: &str) -> String {
        format!(
            "keldstone-sf-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        )
    }

    #[test]
    fn config_defaults_and_bounds_are_explicit() {
        let config = RedisSingleflightConfig::new(Duration::ZERO)
            .wait_timeout(Duration::ZERO)
            .poll_interval(Duration::ZERO)
            .result_ttl(Duration::ZERO);
        assert_eq!(config.lease_ttl, Duration::from_millis(1));
        assert_eq!(config.wait_timeout, Duration::from_millis(1));
        assert_eq!(config.poll_interval, Duration::from_millis(1));
        assert_eq!(config.result_ttl, Duration::from_millis(1));
        assert_eq!(
            RedisSingleflightConfig::default().lease_ttl,
            DEFAULT_LEASE_TTL
        );
        assert_eq!(
            RedisSingleflightConfig::default().wait_timeout,
            DEFAULT_WAIT_TIMEOUT
        );
    }

    #[test]
    fn fill_records_round_trip_values_and_errors() {
        let value = FillRecord {
            fencing_token: 7,
            outcome: FillOutcome::Value("\"cached\"".to_owned()),
        };
        let raw = serde_json::to_string(&value).expect("serialize");
        let record = parse_fill_record(&raw).expect("parse");
        assert_eq!(record.fencing_token, 7);
        let decoded: String = outcome_from_record(record).expect("value");
        assert_eq!(decoded, "cached");

        let error = FillRecord {
            fencing_token: 8,
            outcome: FillOutcome::Error("database unavailable".to_owned()),
        };
        let raw = serde_json::to_string(&error).expect("serialize");
        let record = parse_fill_record(&raw).expect("parse");
        let decoded = outcome_from_record::<String>(record).expect_err("error");
        assert_eq!(decoded.to_string(), "database unavailable");
    }

    #[test]
    fn malformed_results_are_rejected() {
        assert!(parse_fill_record("not-json").is_err());
    }

    #[tokio::test]
    async fn guarded_cache_write_rejects_a_lost_leader_token() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let prefix = live_prefix("guard");
        let config = RedisSingleflightConfig::new(Duration::from_millis(100))
            .wait_timeout(Duration::from_secs(2))
            .poll_interval(Duration::from_millis(10))
            .result_ttl(Duration::from_secs(2));
        let singleflight = RedisSingleflight::connect(&url, config)
            .await
            .expect("singleflight")
            .prefix(prefix.clone());
        let store = crate::RedisCacheStore::connect(&url, 64)
            .await
            .expect("cache store")
            .prefix(prefix);

        let stale = singleflight
            .try_acquire("key")
            .await
            .expect("acquire")
            .expect("leader");
        let stale_token = stale.fencing_token();
        let stale_lock_key = stale.lock_key.clone();
        tokio::time::sleep(Duration::from_millis(150)).await;
        let current = singleflight
            .try_acquire("key")
            .await
            .expect("acquire")
            .expect("replacement after expiry");
        assert!(current.fencing_token() > stale_token);

        let now = unix_millis();
        let stale_record = crate::CacheRecord {
            payload: "\"stale\"".to_owned(),
            expires_at_ms: now.saturating_add(60_000),
            stale_until_ms: now.saturating_add(60_000),
            tags: Vec::new(),
        };
        assert!(
            !store
                .set_if_leader("key", stale_record, &stale_lock_key, stale_token)
                .await
                .expect("stale guarded write")
        );
        assert!(store.get("key").await.expect("get").is_none());

        let fresh_record = crate::CacheRecord {
            payload: "\"fresh\"".to_owned(),
            expires_at_ms: now.saturating_add(60_000),
            stale_until_ms: now.saturating_add(60_000),
            tags: Vec::new(),
        };
        assert!(
            store
                .set_if_leader(
                    "key",
                    fresh_record.clone(),
                    &current.lock_key,
                    current.fencing_token()
                )
                .await
                .expect("fresh guarded write")
        );
        assert_eq!(store.get("key").await.expect("get"), Some(fresh_record));

        assert!(
            !stale
                .complete(&"stale".to_owned())
                .await
                .expect("stale commit")
        );
        assert!(current.release().await.expect("release"));
        store.invalidate_prefix("").await.expect("cleanup");
    }

    #[tokio::test]
    async fn result_records_expire_after_the_configured_ttl() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let prefix = live_prefix("result-ttl");
        let config = RedisSingleflightConfig::new(Duration::from_secs(2))
            .result_ttl(Duration::from_millis(300));
        let singleflight = RedisSingleflight::connect(&url, config)
            .await
            .expect("singleflight")
            .prefix(prefix);
        let lease = singleflight
            .try_acquire("key")
            .await
            .expect("acquire")
            .expect("leader");
        assert!(lease.complete(&"value".to_owned()).await.expect("complete"));

        let mut connection = singleflight.connection.clone();
        let result_key = singleflight.result_key("key");
        let ttl: i64 = redis::cmd("PTTL")
            .arg(&result_key)
            .query_async(&mut connection)
            .await
            .expect("pttl");
        assert!(ttl > 0 && ttl <= 300, "unexpected result ttl {ttl}");
        tokio::time::sleep(Duration::from_millis(400)).await;
        let exists: i64 = redis::cmd("EXISTS")
            .arg(&result_key)
            .query_async(&mut connection)
            .await
            .expect("exists");
        assert_eq!(exists, 0, "result key must expire");
    }
}
