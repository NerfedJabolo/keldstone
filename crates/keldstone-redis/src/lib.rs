//! Official Redis-backed stores for Keldstone sessions, rate limiting,
//! idempotency, and response caching.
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

#[cfg(any(
    feature = "sessions",
    feature = "rate-limit",
    feature = "idempotency",
    feature = "response-cache"
))]
async fn connect_manager(url: &str) -> Result<ConnectionManager, RedisStoreError> {
    let client = redis::Client::open(url)?;
    Ok(ConnectionManager::new(client).await?)
}

#[cfg(any(
    feature = "sessions",
    feature = "rate-limit",
    feature = "idempotency",
    feature = "response-cache"
))]
fn normalize_prefix(prefix: String) -> String {
    if prefix.is_empty() {
        "keldstone:".to_owned()
    } else if prefix.ends_with(':') {
        prefix
    } else {
        format!("{prefix}:")
    }
}

#[cfg(any(feature = "idempotency", feature = "response-cache"))]
mod wire {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Serialize, Deserialize)]
    pub struct WireResponse {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: String,
    }

    impl WireResponse {
        pub fn encode(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> Self {
            Self {
                status: status.as_u16(),
                headers: headers
                    .iter()
                    .map(|(name, value)| {
                        (name.as_str().to_owned(), STANDARD.encode(value.as_bytes()))
                    })
                    .collect(),
                body: STANDARD.encode(body),
            }
        }

        pub fn decode(self) -> Result<(StatusCode, HeaderMap, Vec<u8>), String> {
            let status =
                StatusCode::from_u16(self.status).map_err(|_| "invalid HTTP status".to_owned())?;
            let mut headers = HeaderMap::new();
            for (name, value) in self.headers {
                let name = HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| "invalid HTTP header name".to_owned())?;
                let value = STANDARD
                    .decode(value)
                    .map_err(|_| "invalid base64 header value".to_owned())?;
                let value = HeaderValue::from_bytes(&value)
                    .map_err(|_| "invalid HTTP header value".to_owned())?;
                headers.append(name, value);
            }
            let body = STANDARD
                .decode(self.body)
                .map_err(|_| "invalid base64 response body".to_owned())?;
            Ok((status, headers, body))
        }
    }

    pub fn unix_millis(time: std::time::SystemTime) -> u64 {
        time.duration_since(std::time::UNIX_EPOCH)
            .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }

    pub fn duration_millis(duration: std::time::Duration) -> i64 {
        i64::try_from(duration.as_millis())
            .unwrap_or(i64::MAX)
            .max(1)
    }
}

#[cfg(feature = "idempotency")]
mod idempotency {
    use std::time::Duration;

    use keldstone::{
        IdempotencyClaim, IdempotencyResponse, IdempotencyStore, IdempotencyStoreError,
    };
    use redis::aio::ConnectionManager;
    use serde::Deserialize;

    use crate::wire::{WireResponse, duration_millis};

    const BEGIN_SCRIPT: &str = r#"
local state = redis.call('HGET', KEYS[1], 'state')
if not state then
  redis.call('HSET', KEYS[1], 'state', 'pending', 'fp', ARGV[1])
  redis.call('PEXPIRE', KEYS[1], ARGV[2])
  return cjson.encode({status='acquired'})
end
local fp = redis.call('HGET', KEYS[1], 'fp')
if fp ~= ARGV[1] then
  return cjson.encode({status='mismatch'})
end
if state == 'pending' then
  local ttl = redis.call('PTTL', KEYS[1])
  if ttl < 0 then
    ttl = tonumber(ARGV[2])
  end
  return cjson.encode({status='pending', retry_after=ttl})
end
return cjson.encode({status='completed', response=redis.call('HGET', KEYS[1], 'response')})
"#;

    const COMPLETE_SCRIPT: &str = r#"
local state = redis.call('HGET', KEYS[1], 'state')
local fp = redis.call('HGET', KEYS[1], 'fp')
if state ~= 'pending' or fp ~= ARGV[1] then
  return 0
end
redis.call('HSET', KEYS[1], 'state', 'complete', 'response', ARGV[2])
redis.call('PEXPIRE', KEYS[1], ARGV[3])
return 1
"#;

    const ABORT_SCRIPT: &str = r#"
local state = redis.call('HGET', KEYS[1], 'state')
local fp = redis.call('HGET', KEYS[1], 'fp')
if state == 'pending' and fp == ARGV[1] then
  redis.call('DEL', KEYS[1])
  return 1
end
return 0
"#;

    #[derive(Deserialize)]
    struct BeginReply {
        status: String,
        #[serde(default)]
        retry_after: u64,
        #[serde(default)]
        response: Option<String>,
    }

    /// A Redis-backed `IdempotencyStore`.
    #[derive(Clone)]
    pub struct RedisIdempotencyStore {
        connection: ConnectionManager,
        prefix: String,
    }

    impl RedisIdempotencyStore {
        /// Wrap an existing Redis connection manager.
        pub fn new(connection: ConnectionManager) -> Self {
            Self {
                connection,
                prefix: "keldstone:".to_owned(),
            }
        }

        /// Connect to a Redis URL.
        pub async fn connect(url: &str) -> Result<Self, crate::RedisStoreError> {
            Ok(Self::new(crate::connect_manager(url).await?))
        }

        /// Change the key namespace prefix.
        pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
            self.prefix = crate::normalize_prefix(prefix.into());
            self
        }

        fn key(&self, key: &str) -> String {
            format!("{}idempotency:{key}", self.prefix)
        }
    }

    impl IdempotencyStore for RedisIdempotencyStore {
        fn begin<'a>(
            &'a self,
            key: &'a str,
            fingerprint: &'a str,
            _ttl: Duration,
            in_progress_ttl: Duration,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<IdempotencyClaim, IdempotencyStoreError>>
                    + Send
                    + 'a,
            >,
        > {
            let mut connection = self.connection.clone();
            let key = self.key(key);
            let fingerprint = fingerprint.to_owned();
            let lease_ms = duration_millis(in_progress_ttl);
            Box::pin(async move {
                let reply: String = redis::cmd("EVAL")
                    .arg(BEGIN_SCRIPT)
                    .arg(1)
                    .arg(&key)
                    .arg(&fingerprint)
                    .arg(lease_ms)
                    .query_async(&mut connection)
                    .await
                    .map_err(|error| IdempotencyStoreError::new(error.to_string()))?;
                let reply: BeginReply = serde_json::from_str(&reply)
                    .map_err(|error| IdempotencyStoreError::new(error.to_string()))?;
                match reply.status.as_str() {
                    "acquired" => Ok(IdempotencyClaim::Acquired),
                    "mismatch" => Ok(IdempotencyClaim::Mismatch),
                    "pending" => Ok(IdempotencyClaim::InProgress {
                        retry_after: Duration::from_millis(reply.retry_after.max(1)),
                    }),
                    "completed" => {
                        let response = reply.response.ok_or_else(|| {
                            IdempotencyStoreError::new("stored response is missing")
                        })?;
                        let wire: WireResponse =
                            serde_json::from_str(&response).map_err(|error| {
                                IdempotencyStoreError::new(format!(
                                    "invalid stored response: {error}"
                                ))
                            })?;
                        let (status, headers, body) = wire.decode().map_err(|error| {
                            IdempotencyStoreError::new(format!("invalid stored response: {error}"))
                        })?;
                        Ok(IdempotencyClaim::Completed(IdempotencyResponse {
                            status,
                            headers,
                            body: body.into(),
                        }))
                    }
                    _ => Err(IdempotencyStoreError::new("invalid idempotency reply")),
                }
            })
        }

        fn complete<'a>(
            &'a self,
            key: &'a str,
            fingerprint: &'a str,
            response: IdempotencyResponse,
            ttl: Duration,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<(), IdempotencyStoreError>> + Send + 'a>,
        > {
            let mut connection = self.connection.clone();
            let key = self.key(key);
            let fingerprint = fingerprint.to_owned();
            let response = WireResponse::encode(response.status, &response.headers, &response.body);
            let response = serde_json::to_string(&response)
                .map_err(|error| IdempotencyStoreError::new(error.to_string()));
            let ttl_ms = duration_millis(ttl);
            Box::pin(async move {
                let response = response?;
                let stored: i64 = redis::cmd("EVAL")
                    .arg(COMPLETE_SCRIPT)
                    .arg(1)
                    .arg(&key)
                    .arg(&fingerprint)
                    .arg(&response)
                    .arg(ttl_ms)
                    .query_async(&mut connection)
                    .await
                    .map_err(|error| IdempotencyStoreError::new(error.to_string()))?;
                if stored == 0 {
                    return Err(IdempotencyStoreError::new(
                        "idempotency claim is no longer pending",
                    ));
                }
                Ok(())
            })
        }

        fn abort<'a>(
            &'a self,
            key: &'a str,
            fingerprint: &'a str,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<(), IdempotencyStoreError>> + Send + 'a>,
        > {
            let mut connection = self.connection.clone();
            let key = self.key(key);
            let fingerprint = fingerprint.to_owned();
            Box::pin(async move {
                let _: i64 = redis::cmd("EVAL")
                    .arg(ABORT_SCRIPT)
                    .arg(1)
                    .arg(&key)
                    .arg(&fingerprint)
                    .query_async(&mut connection)
                    .await
                    .map_err(|error| IdempotencyStoreError::new(error.to_string()))?;
                Ok(())
            })
        }
    }
}

#[cfg(feature = "response-cache")]
mod response_cache {
    use std::time::{Duration, SystemTime};

    use keldstone::{CachedResponse, ResponseCacheStore};
    use redis::aio::ConnectionManager;
    use serde::{Deserialize, Serialize};

    use crate::wire::{WireResponse, duration_millis, unix_millis};

    #[derive(Serialize, Deserialize)]
    struct StoredCache {
        response: WireResponse,
        stored_at_ms: u64,
        expires_at_ms: u64,
    }

    /// A Redis-backed `ResponseCacheStore`.
    #[derive(Clone)]
    pub struct RedisResponseCacheStore {
        connection: ConnectionManager,
        prefix: String,
    }

    impl RedisResponseCacheStore {
        /// Wrap an existing Redis connection manager.
        pub fn new(connection: ConnectionManager) -> Self {
            Self {
                connection,
                prefix: "keldstone:".to_owned(),
            }
        }

        /// Connect to a Redis URL.
        pub async fn connect(url: &str) -> Result<Self, crate::RedisStoreError> {
            Ok(Self::new(crate::connect_manager(url).await?))
        }

        /// Change the key namespace prefix.
        pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
            self.prefix = crate::normalize_prefix(prefix.into());
            self
        }

        fn key(&self, key: &str) -> String {
            format!("{}response-cache:{key}", self.prefix)
        }
    }

    impl ResponseCacheStore for RedisResponseCacheStore {
        fn get<'a>(
            &'a self,
            key: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<CachedResponse>> + Send + 'a>>
        {
            let mut connection = self.connection.clone();
            let key = self.key(key);
            Box::pin(async move {
                let value: Option<String> = redis::cmd("GET")
                    .arg(&key)
                    .query_async(&mut connection)
                    .await
                    .ok()?;
                let stored: StoredCache = serde_json::from_str(&value?).ok()?;
                let now = unix_millis(SystemTime::now());
                if stored.expires_at_ms <= now {
                    return None;
                }
                let (status, headers, body) = stored.response.decode().ok()?;
                Some(CachedResponse {
                    status,
                    headers,
                    body: body.into(),
                    stored_at: SystemTime::UNIX_EPOCH + Duration::from_millis(stored.stored_at_ms),
                    expires_at: SystemTime::UNIX_EPOCH
                        + Duration::from_millis(stored.expires_at_ms),
                })
            })
        }

        fn put<'a>(
            &'a self,
            key: &'a str,
            response: CachedResponse,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
            let mut connection = self.connection.clone();
            let key = self.key(key);
            Box::pin(async move {
                let now = unix_millis(SystemTime::now());
                let expires_at_ms = unix_millis(response.expires_at);
                if expires_at_ms <= now {
                    return;
                }
                let stored = StoredCache {
                    response: WireResponse::encode(
                        response.status,
                        &response.headers,
                        &response.body,
                    ),
                    stored_at_ms: unix_millis(response.stored_at),
                    expires_at_ms,
                };
                let Ok(value) = serde_json::to_string(&stored) else {
                    return;
                };
                let ttl_ms = duration_millis(Duration::from_millis(expires_at_ms - now));
                let _ = redis::cmd("SET")
                    .arg(&key)
                    .arg(value)
                    .arg("PX")
                    .arg(ttl_ms)
                    .query_async::<()>(&mut connection)
                    .await;
            })
        }
    }
}

#[cfg(feature = "sessions")]
mod sessions {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use keldstone::sessions::{SessionRecord, SessionStore, SessionStoreError, StoreFuture};
    use redis::aio::ConnectionManager;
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
                prefix: "keldstone:".to_owned(),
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

    use keldstone::{
        RateLimitAlgorithm, RateLimitDecision, RateLimitStore, RateLimitStoreError,
        RateLimitStoreFuture,
    };
    use redis::aio::ConnectionManager;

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

    const SLIDING_WINDOW_SCRIPT: &str = r#"
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local window = tonumber(ARGV[1])
local limit = tonumber(ARGV[2])
local ws = tonumber(redis.call('HGET', KEYS[1], 'ws') or now)
local current = tonumber(redis.call('HGET', KEYS[1], 'current') or 0)
local previous = tonumber(redis.call('HGET', KEYS[1], 'previous') or 0)
if now - ws >= window then
  local windows = math.floor((now - ws) / window)
  if windows == 1 then
    previous = current
  else
    previous = 0
  end
  current = 0
  ws = ws + windows * window
end
local elapsed = now - ws
local weight = 1 - elapsed / window
local estimated = previous * weight + current
local allowed = estimated + 1 <= limit + 0.000000001
if allowed then
  current = current + 1
end
local after = previous * weight + current
local remaining = math.max(0, math.floor(limit - after))
redis.call('HSET', KEYS[1], 'ws', ws, 'current', current, 'previous', previous)
redis.call('PEXPIRE', KEYS[1], window * 2)
return {allowed and 1 or 0, remaining, window - elapsed}
"#;

    const TOKEN_BUCKET_SCRIPT: &str = r#"
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local window = tonumber(ARGV[1])
local limit = tonumber(ARGV[2])
local tokens = tonumber(redis.call('HGET', KEYS[1], 'tokens') or limit)
local last = tonumber(redis.call('HGET', KEYS[1], 'last') or now)
local rate = limit / window
tokens = math.min(limit, tokens + (now - last) * rate)
local allowed = tokens >= 1
if allowed then
  tokens = tokens - 1
end
local remaining = math.max(0, math.floor(tokens))
local reset = window
if rate > 0 then
  reset = (limit - tokens) / rate
end
redis.call('HSET', KEYS[1], 'tokens', tokens, 'last', now)
redis.call('PEXPIRE', KEYS[1], window * 2)
return {allowed and 1 or 0, remaining, reset}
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
                prefix: "keldstone:".to_owned(),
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

        fn algorithm_key(&self, key: &str, algorithm: RateLimitAlgorithm) -> String {
            match algorithm {
                RateLimitAlgorithm::FixedWindow => self.key(key),
                RateLimitAlgorithm::SlidingWindowCounter => {
                    format!("{}ratelimit:sliding:{key}", self.prefix)
                }
                RateLimitAlgorithm::TokenBucket => {
                    format!("{}ratelimit:token:{key}", self.prefix)
                }
            }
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

        fn decide_with<'a>(
            &'a self,
            key: &'a str,
            algorithm: RateLimitAlgorithm,
            limit: u32,
            window: Duration,
        ) -> RateLimitStoreFuture<'a> {
            if algorithm == RateLimitAlgorithm::FixedWindow {
                return self.decide(key, limit, window);
            }
            let mut connection = self.connection.clone();
            let key = self.algorithm_key(key, algorithm);
            Box::pin(async move {
                let window_ms = u64::try_from(window.as_millis()).unwrap_or(u64::MAX).max(1);
                let script = match algorithm {
                    RateLimitAlgorithm::SlidingWindowCounter => SLIDING_WINDOW_SCRIPT,
                    RateLimitAlgorithm::TokenBucket => TOKEN_BUCKET_SCRIPT,
                    RateLimitAlgorithm::FixedWindow => unreachable!(),
                };
                let (allowed, remaining, reset_ms): (i64, i64, i64) = redis::cmd("EVAL")
                    .arg(script)
                    .arg(1)
                    .arg(&key)
                    .arg(window_ms)
                    .arg(limit)
                    .query_async(&mut connection)
                    .await
                    .map_err(|error| RateLimitStoreError::new(error.to_string()))?;
                Ok(RateLimitDecision {
                    allowed: allowed != 0,
                    remaining: u32::try_from(remaining.max(0)).unwrap_or(0),
                    reset_seconds: u64::try_from((reset_ms.max(1) + 999) / 1000).unwrap_or(1),
                })
            })
        }
    }
}

#[cfg(feature = "idempotency")]
pub use idempotency::RedisIdempotencyStore;
#[cfg(feature = "rate-limit")]
pub use rate_limit::RedisRateLimitStore;
#[cfg(feature = "response-cache")]
pub use response_cache::RedisResponseCacheStore;
#[cfg(feature = "sessions")]
pub use sessions::RedisSessionStore;

#[cfg(all(test, feature = "sessions", feature = "rate-limit"))]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use keldstone::RateLimitStore;
    use keldstone::sessions::{SessionRecord, SessionStore};
    use serde_json::Map;

    use crate::{RedisRateLimitStore, RedisSessionStore};

    fn test_prefix(label: &str) -> String {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("keldstone-test-{label}-{}-{stamp}", std::process::id())
    }

    #[tokio::test]
    async fn redis_sessions_round_trip() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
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
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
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

    #[tokio::test]
    async fn redis_rate_limit_extended_algorithms() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let store = RedisRateLimitStore::connect(&url)
            .await
            .unwrap()
            .prefix(test_prefix("rate-limit-algorithms"));
        for algorithm in [
            keldstone::RateLimitAlgorithm::SlidingWindowCounter,
            keldstone::RateLimitAlgorithm::TokenBucket,
        ] {
            let key = format!("{algorithm:?}");
            let first = store
                .decide_with(&key, algorithm, 2, Duration::from_secs(30))
                .await
                .unwrap();
            assert!(first.allowed);
            assert_eq!(first.remaining, 1);
            let second = store
                .decide_with(&key, algorithm, 2, Duration::from_secs(30))
                .await
                .unwrap();
            assert!(second.allowed);
            let third = store
                .decide_with(&key, algorithm, 2, Duration::from_secs(30))
                .await
                .unwrap();
            assert!(!third.allowed);
        }
    }
}

#[cfg(all(test, feature = "idempotency", feature = "response-cache"))]
mod extension_store_tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use http::{HeaderMap, HeaderValue, StatusCode};
    use keldstone::{
        CachedResponse, IdempotencyClaim, IdempotencyResponse, IdempotencyStore, ResponseCacheStore,
    };

    use crate::{RedisIdempotencyStore, RedisResponseCacheStore};

    fn prefix(label: &str) -> String {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("keldstone-test-{label}-{}-{stamp}", std::process::id())
    }

    #[tokio::test]
    async fn redis_idempotency_round_trip() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let store = RedisIdempotencyStore::connect(&url)
            .await
            .unwrap()
            .prefix(prefix("idempotency"));
        let key = "key";
        assert!(matches!(
            store
                .begin(
                    key,
                    "fingerprint",
                    Duration::from_secs(30),
                    Duration::from_secs(5)
                )
                .await
                .unwrap(),
            IdempotencyClaim::Acquired
        ));
        assert!(matches!(
            store
                .begin(
                    key,
                    "fingerprint",
                    Duration::from_secs(30),
                    Duration::from_secs(5)
                )
                .await
                .unwrap(),
            IdempotencyClaim::InProgress { .. }
        ));
        let mut headers = HeaderMap::new();
        headers.append("content-type", HeaderValue::from_static("text/plain"));
        store
            .complete(
                key,
                "fingerprint",
                IdempotencyResponse {
                    status: StatusCode::CREATED,
                    headers,
                    body: b"stored".as_slice().into(),
                },
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        match store
            .begin(
                key,
                "fingerprint",
                Duration::from_secs(30),
                Duration::from_secs(5),
            )
            .await
            .unwrap()
        {
            IdempotencyClaim::Completed(response) => {
                assert_eq!(response.status, StatusCode::CREATED);
                assert_eq!(response.headers.get("content-type").unwrap(), "text/plain");
                assert_eq!(response.body, b"stored".as_slice());
            }
            other => panic!("unexpected claim: {other:?}"),
        }
        assert!(matches!(
            store
                .begin(
                    key,
                    "other",
                    Duration::from_secs(30),
                    Duration::from_secs(5)
                )
                .await
                .unwrap(),
            IdempotencyClaim::Mismatch
        ));
    }

    #[tokio::test]
    async fn redis_response_cache_round_trip() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let store = RedisResponseCacheStore::connect(&url)
            .await
            .unwrap()
            .prefix(prefix("cache"));
        let now = SystemTime::now();
        let mut headers = HeaderMap::new();
        headers.append("etag", HeaderValue::from_static("W/\"test\""));
        store
            .put(
                "key",
                CachedResponse {
                    status: StatusCode::OK,
                    headers,
                    body: b"cached".as_slice().into(),
                    stored_at: now,
                    expires_at: now + Duration::from_secs(30),
                },
            )
            .await;
        let cached = store.get("key").await.unwrap();
        assert_eq!(cached.status, StatusCode::OK);
        assert_eq!(cached.body, b"cached".as_slice());
        assert_eq!(cached.headers.get("etag").unwrap(), "W/\"test\"");
    }
}
