//! Official Redis-backed stores for Rustify sessions and rate limiting.
//!
//! The crate is opt-in and uses a single [`redis::aio::ConnectionManager`] per
//! store. Store errors are surfaced to the session middleware (500/503 on save)
//! and fail open in the rate-limit middleware.

use std::fmt;

use redis::aio::ConnectionManager;

/// A shared Redis connection manager.
pub type RedisConnection = ConnectionManager;

/// A Redis connection or command error.
#[derive(Debug)]
pub struct RedisStoreError(redis::RedisError);

impl RedisStoreError {
    /// Borrow the Redis error.
    pub fn as_redis(&self) -> &redis::RedisError {
        &self.0
    }
}

impl fmt::Display for RedisStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for RedisStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<redis::RedisError> for RedisStoreError {
    fn from(error: redis::RedisError) -> Self {
        Self(error)
    }
}

#[cfg(any(feature = "sessions", feature = "rate-limit"))]
async fn connect_manager(url: &str) -> Result<ConnectionManager, RedisStoreError> {
    let client = redis::Client::open(url)?;
    Ok(ConnectionManager::new(client).await?)
}

#[cfg(any(feature = "sessions", feature = "rate-limit"))]
fn normalize_prefix(prefix: String) -> String {
    if prefix.is_empty() {
        "rustify:".to_owned()
    } else if prefix.ends_with(':') {
        prefix
    } else {
        format!("{prefix}:")
    }
}

#[cfg(feature = "sessions")]
mod sessions {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use redis::aio::ConnectionManager;
    use rustify::sessions::{SessionRecord, SessionStore, SessionStoreError, StoreFuture};
    use serde::{Deserialize, Serialize};
    use serde_json::{Map, Value};

    use crate::{RedisStoreError, connect_manager, normalize_prefix};

    #[derive(Serialize)]
    struct StoredSessionRef<'a> {
        data: &'a Map<String, Value>,
        expires_at_ms: u64,
    }

    #[derive(Deserialize)]
    struct StoredSession {
        data: Map<String, Value>,
        expires_at_ms: u64,
    }

    /// A Redis-backed `SessionStore`.
    #[derive(Clone)]
    pub struct RedisSessionStore {
        connection: ConnectionManager,
        prefix: String,
    }

    impl RedisSessionStore {
        /// Wrap an existing Redis connection manager.
        pub fn new(connection: ConnectionManager) -> Self {
            Self {
                connection,
                prefix: "rustify:".to_owned(),
            }
        }

        /// Connect to a Redis URL.
        pub async fn connect(url: &str) -> Result<Self, RedisStoreError> {
            Ok(Self::new(connect_manager(url).await?))
        }

        /// Change the key namespace prefix.
        pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
            self.prefix = normalize_prefix(prefix.into());
            self
        }

        fn key(&self, id: &str) -> String {
            format!("{}session:{id}", self.prefix)
        }
    }

    impl SessionStore for RedisSessionStore {
        fn load<'a>(&'a self, id: &'a str) -> StoreFuture<'a, Option<SessionRecord>> {
            let mut connection = self.connection.clone();
            let key = self.key(id);
            Box::pin(async move {
                let value: Option<String> = redis::cmd("GET")
                    .arg(&key)
                    .query_async(&mut connection)
                    .await
                    .map_err(|error| SessionStoreError::new(error.to_string()))?;
                let Some(value) = value else {
                    return Ok(None);
                };
                let stored: StoredSession = serde_json::from_str(&value).map_err(|error| {
                    SessionStoreError::new(format!("invalid session record: {error}"))
                })?;
                let now_ms = unix_millis(SystemTime::now());
                if stored.expires_at_ms <= now_ms {
                    let _: Result<i64, _> = redis::cmd("DEL")
                        .arg(&key)
                        .query_async(&mut connection)
                        .await;
                    return Ok(None);
                }
                Ok(Some(SessionRecord {
                    data: stored.data,
                    expires_at: UNIX_EPOCH + Duration::from_millis(stored.expires_at_ms),
                }))
            })
        }

        fn save<'a>(&'a self, id: &'a str, record: SessionRecord) -> StoreFuture<'a, ()> {
            let mut connection = self.connection.clone();
            let key = self.key(id);
            Box::pin(async move {
                let now_ms = unix_millis(SystemTime::now());
                let expires_at_ms = unix_millis(record.expires_at);
                if expires_at_ms <= now_ms {
                    let _: i64 = redis::cmd("DEL")
                        .arg(&key)
                        .query_async(&mut connection)
                        .await
                        .map_err(|error| SessionStoreError::new(error.to_string()))?;
                    return Ok(());
                }
                let ttl_ms = expires_at_ms - now_ms;
                let value = serde_json::to_string(&StoredSessionRef {
                    data: &record.data,
                    expires_at_ms,
                })
                .map_err(|error| SessionStoreError::new(error.to_string()))?;
                let _: () = redis::cmd("SET")
                    .arg(&key)
                    .arg(value)
                    .arg("PX")
                    .arg(ttl_ms)
                    .query_async(&mut connection)
                    .await
                    .map_err(|error| SessionStoreError::new(error.to_string()))?;
                Ok(())
            })
        }

        fn delete<'a>(&'a self, id: &'a str) -> StoreFuture<'a, ()> {
            let mut connection = self.connection.clone();
            let key = self.key(id);
            Box::pin(async move {
                let _: i64 = redis::cmd("DEL")
                    .arg(&key)
                    .query_async(&mut connection)
                    .await
                    .map_err(|error| SessionStoreError::new(error.to_string()))?;
                Ok(())
            })
        }
    }

    fn unix_millis(time: SystemTime) -> u64 {
        time.duration_since(UNIX_EPOCH)
            .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

#[cfg(feature = "rate-limit")]
mod rate_limit {
    use std::time::Duration;

    use redis::aio::ConnectionManager;
    use rustify::{RateLimitDecision, RateLimitStore, RateLimitStoreError, RateLimitStoreFuture};

    use crate::{RedisStoreError, connect_manager, normalize_prefix};

    const FIXED_WINDOW_SCRIPT: &str = r#"
local current = redis.call('INCR', KEYS[1])
if current == 1 then
  redis.call('PEXPIRE', KEYS[1], ARGV[1])
end
local ttl = redis.call('PTTL', KEYS[1])
if ttl < 0 then
  redis.call('PEXPIRE', KEYS[1], ARGV[1])
  ttl = tonumber(ARGV[1])
end
return {current, ttl}
"#;

    /// A Redis-backed fixed-window `RateLimitStore`.
    #[derive(Clone)]
    pub struct RedisRateLimitStore {
        connection: ConnectionManager,
        prefix: String,
    }

    impl RedisRateLimitStore {
        /// Wrap an existing Redis connection manager.
        pub fn new(connection: ConnectionManager) -> Self {
            Self {
                connection,
                prefix: "rustify:".to_owned(),
            }
        }

        /// Connect to a Redis URL.
        pub async fn connect(url: &str) -> Result<Self, RedisStoreError> {
            Ok(Self::new(connect_manager(url).await?))
        }

        /// Change the key namespace prefix.
        pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
            self.prefix = normalize_prefix(prefix.into());
            self
        }

        fn key(&self, key: &str) -> String {
            format!("{}ratelimit:{key}", self.prefix)
        }
    }

    impl RateLimitStore for RedisRateLimitStore {
        fn decide<'a>(
            &'a self,
            key: &'a str,
            limit: u32,
            window: Duration,
        ) -> RateLimitStoreFuture<'a> {
            let mut connection = self.connection.clone();
            let key = self.key(key);
            Box::pin(async move {
                let window_ms = u64::try_from(window.as_millis()).unwrap_or(u64::MAX).max(1);
                let (current, ttl_ms): (i64, i64) = redis::cmd("EVAL")
                    .arg(FIXED_WINDOW_SCRIPT)
                    .arg(1)
                    .arg(&key)
                    .arg(window_ms)
                    .query_async(&mut connection)
                    .await
                    .map_err(|error| RateLimitStoreError::new(error.to_string()))?;
                let limit = i64::from(limit);
                let allowed = current <= limit;
                let remaining = if allowed {
                    u32::try_from(limit - current).unwrap_or(0)
                } else {
                    0
                };
                let reset_seconds = u64::try_from((ttl_ms.max(1) + 999) / 1000).unwrap_or(1);
                Ok(RateLimitDecision {
                    allowed,
                    remaining,
                    reset_seconds,
                })
            })
        }
    }
}

#[cfg(feature = "rate-limit")]
pub use rate_limit::RedisRateLimitStore;
#[cfg(feature = "sessions")]
pub use sessions::RedisSessionStore;

#[cfg(all(test, feature = "sessions", feature = "rate-limit"))]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use rustify::RateLimitStore;
    use rustify::sessions::{SessionRecord, SessionStore};
    use serde_json::Map;

    use crate::{RedisRateLimitStore, RedisSessionStore};

    fn test_prefix(label: &str) -> String {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("rustify-test-{label}-{}-{stamp}", std::process::id())
    }

    #[tokio::test]
    async fn redis_sessions_round_trip() {
        let Ok(url) = std::env::var("RUSTIFY_REDIS_URL") else {
            return;
        };
        let store = RedisSessionStore::connect(&url)
            .await
            .unwrap()
            .prefix(test_prefix("session"));
        let id = "session-id";
        let record = SessionRecord {
            data: Map::from_iter([("user".to_owned(), serde_json::json!("Ada"))]),
            expires_at: SystemTime::now() + Duration::from_secs(30),
        };
        store.save(id, record.clone()).await.unwrap();
        let loaded = store.load(id).await.unwrap().expect("session record");
        assert_eq!(loaded.data, record.data);
        store.delete(id).await.unwrap();
        assert!(store.load(id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn redis_rate_limit_counts_and_resets() {
        let Ok(url) = std::env::var("RUSTIFY_REDIS_URL") else {
            return;
        };
        let store = RedisRateLimitStore::connect(&url)
            .await
            .unwrap()
            .prefix(test_prefix("rate-limit"));
        let key = "client-key";
        let first = store.decide(key, 2, Duration::from_secs(30)).await.unwrap();
        assert!(first.allowed);
        assert_eq!(first.remaining, 1);
        let second = store.decide(key, 2, Duration::from_secs(30)).await.unwrap();
        assert!(second.allowed);
        assert_eq!(second.remaining, 0);
        let third = store.decide(key, 2, Duration::from_secs(30)).await.unwrap();
        assert!(!third.allowed);
        assert_eq!(third.remaining, 0);
        assert!(third.reset_seconds >= 1);
    }
}
