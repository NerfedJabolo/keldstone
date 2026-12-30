//! Redis-backed leases using `SET NX PX` and compare-and-change Lua scripts.

use std::time::{Duration, SystemTime};

use redis::aio::ConnectionManager;

use crate::backend::{LeaseBackend, LeaseFuture, LeaseStatus};
use crate::validation::{
    DEFAULT_NAMESPACE, normalize_namespace, ttl_millis, validate_name, validate_owner,
};
use crate::{LeaseError, LeaseResult};

const ACQUIRE_SCRIPT: &str = r#"
if redis.call('EXISTS', KEYS[1]) == 1 then
    return false
end
redis.call('INCR', KEYS[2])
local token = redis.call('GET', KEYS[2])
local stored = redis.call('SET', KEYS[1], token .. ':' .. ARGV[2], 'NX', 'PX', ARGV[1])
if not stored then
    return false
end
return token
"#;

const RENEW_SCRIPT: &str = r#"
local current = redis.call('GET', KEYS[1])
if not current or current ~= ARGV[1] .. ':' .. ARGV[2] then
    return 0
end
redis.call('PEXPIRE', KEYS[1], ARGV[3])
return 1
"#;

const RELEASE_SCRIPT: &str = r#"
local current = redis.call('GET', KEYS[1])
if not current or current ~= ARGV[1] .. ':' .. ARGV[2] then
    return 0
end
redis.call('DEL', KEYS[1])
return 1
"#;

const INSPECT_SCRIPT: &str = r#"
local current = redis.call('GET', KEYS[1])
if not current then
    return {}
end
local separator = string.find(current, ':', 1, true)
if not separator then
    return {}
end
local token = string.sub(current, 1, separator - 1)
local ttl = redis.call('PTTL', KEYS[1])
if ttl < 1 then
    return {}
end
return {token, tostring(ttl)}
"#;

/// Redis-backed lease backend.
///
/// Lease keys hold `fencing_token:owner`, are created with `SET ... NX PX`,
/// and expire through the Redis server TTL. Renew and release compare the held
/// value and change or delete the key inside Lua scripts, so stale owners
/// cannot alter a newer lease. A single persistent fencing counter per prefix
/// supplies monotonically increasing tokens.
///
/// Use [`RedisLeaseBackend::from_connection`] when the application already
/// owns a [`ConnectionManager`], including when it needs custom Redis client
/// options. The `connect` helpers use a default connection manager without
/// dependency-level TLS features.
#[derive(Clone)]
pub struct RedisLeaseBackend {
    connection: ConnectionManager,
    prefix: String,
    fence_key: String,
}

impl RedisLeaseBackend {
    /// Connect to Redis and use the default key prefix.
    pub async fn connect(url: &str) -> LeaseResult<Self> {
        Self::connect_with_prefix(url, DEFAULT_NAMESPACE).await
    }

    /// Connect to Redis and use a custom key prefix.
    ///
    /// Trailing colons are removed. The prefix must be 1 to 64 printable ASCII
    /// bytes without braces, which keeps the `{leases}` Redis hash tag fixed
    /// for the lease and fencing keys. Invalid prefixes are rejected before a
    /// connection is attempted.
    pub async fn connect_with_prefix(url: &str, prefix: impl Into<String>) -> LeaseResult<Self> {
        let prefix = normalize_namespace(prefix)?;
        let client = redis::Client::open(url).map_err(|_| LeaseError::Backend("redis connect"))?;
        let connection = ConnectionManager::new(client)
            .await
            .map_err(|_| LeaseError::Backend("redis connect"))?;
        Ok(Self::new(connection, prefix))
    }

    /// Wrap an existing Redis connection manager with the default prefix.
    pub fn from_connection(connection: ConnectionManager) -> Self {
        Self::new(connection, DEFAULT_NAMESPACE.to_owned())
    }

    /// Wrap an existing Redis connection manager with a custom prefix.
    pub fn from_connection_with_prefix(
        connection: ConnectionManager,
        prefix: impl Into<String>,
    ) -> LeaseResult<Self> {
        Ok(Self::new(connection, normalize_namespace(prefix)?))
    }

    fn new(connection: ConnectionManager, prefix: String) -> Self {
        let fence_key = format!("{prefix}:{{leases}}:fence");
        Self {
            connection,
            prefix,
            fence_key,
        }
    }

    fn lease_key(&self, name: &str) -> String {
        format!("{}:{{leases}}:lease:{name}", self.prefix)
    }

    fn status(token: u64, ttl_ms: i64, operation: &'static str) -> LeaseResult<LeaseStatus> {
        let ttl = u64::try_from(ttl_ms).map_err(|_| LeaseError::Backend(operation))?;
        let expires_at = SystemTime::now()
            .checked_add(Duration::from_millis(ttl))
            .ok_or(LeaseError::Backend(operation))?;
        Ok(LeaseStatus {
            fencing_token: token,
            expires_at,
        })
    }
}

impl LeaseBackend for RedisLeaseBackend {
    fn try_acquire<'a>(
        &'a self,
        name: &'a str,
        owner: &'a str,
        ttl: Duration,
    ) -> LeaseFuture<'a, Option<LeaseStatus>> {
        Box::pin(async move {
            validate_name(name)?;
            validate_owner(owner)?;
            let ttl_ms = ttl_millis(ttl)?;
            let mut connection = self.connection.clone();
            let lease_key = self.lease_key(name);
            let token: Option<String> = redis::cmd("EVAL")
                .arg(ACQUIRE_SCRIPT)
                .arg(2)
                .arg(&lease_key)
                .arg(&self.fence_key)
                .arg(ttl_ms)
                .arg(owner)
                .query_async(&mut connection)
                .await
                .map_err(|_| LeaseError::Backend("redis acquire"))?;
            let Some(token) = token else {
                return Ok(None);
            };
            let token = token
                .parse::<u64>()
                .map_err(|_| LeaseError::Backend("redis acquire"))?;
            if token == 0 {
                return Err(LeaseError::Backend("redis acquire"));
            }
            Ok(Some(Self::status(token, ttl_ms, "redis acquire")?))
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
            let ttl_ms = ttl_millis(ttl)?;
            let mut connection = self.connection.clone();
            let lease_key = self.lease_key(name);
            let renewed: i64 = redis::cmd("EVAL")
                .arg(RENEW_SCRIPT)
                .arg(1)
                .arg(&lease_key)
                .arg(fencing_token.to_string())
                .arg(owner)
                .arg(ttl_ms)
                .query_async(&mut connection)
                .await
                .map_err(|_| LeaseError::Backend("redis renew"))?;
            if renewed != 1 {
                return Ok(None);
            }
            Ok(Some(Self::status(fencing_token, ttl_ms, "redis renew")?))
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
            let mut connection = self.connection.clone();
            let lease_key = self.lease_key(name);
            let released: i64 = redis::cmd("EVAL")
                .arg(RELEASE_SCRIPT)
                .arg(1)
                .arg(&lease_key)
                .arg(fencing_token.to_string())
                .arg(owner)
                .query_async(&mut connection)
                .await
                .map_err(|_| LeaseError::Backend("redis release"))?;
            Ok(released == 1)
        })
    }

    fn inspect<'a>(&'a self, name: &'a str) -> LeaseFuture<'a, Option<LeaseStatus>> {
        Box::pin(async move {
            validate_name(name)?;
            let mut connection = self.connection.clone();
            let lease_key = self.lease_key(name);
            let values: Vec<String> = redis::cmd("EVAL")
                .arg(INSPECT_SCRIPT)
                .arg(1)
                .arg(&lease_key)
                .query_async(&mut connection)
                .await
                .map_err(|_| LeaseError::Backend("redis inspect"))?;
            if values.is_empty() {
                return Ok(None);
            }
            if values.len() != 2 {
                return Err(LeaseError::Backend("redis inspect"));
            }
            let token = values[0]
                .parse::<u64>()
                .map_err(|_| LeaseError::Backend("redis inspect"))?;
            let ttl_ms = values[1]
                .parse::<i64>()
                .map_err(|_| LeaseError::Backend("redis inspect"))?;
            if token == 0 || ttl_ms < 1 {
                return Ok(None);
            }
            Ok(Some(Self::status(token, ttl_ms, "redis inspect")?))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use crate::{LeaseBackend, LeaseError, LeaseManager};

    use super::RedisLeaseBackend;

    fn unique_prefix(label: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        format!("keldstone_lease_{label}_{}_{nanos}", std::process::id())
    }

    #[tokio::test]
    async fn invalid_prefix_is_rejected_before_connecting() {
        let result =
            RedisLeaseBackend::connect_with_prefix("redis://127.0.0.1:1", "bad prefix").await;
        assert_eq!(result.err(), Some(LeaseError::InvalidNamespace));
    }

    #[tokio::test]
    async fn redis_lease_lifecycle_when_url_is_available() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let prefix = format!("keldstone_lease_test_{}_{nanos}", std::process::id());
        let backend = RedisLeaseBackend::connect_with_prefix(&url, prefix)
            .await
            .expect("redis lease backend");
        let manager = LeaseManager::new(backend);

        let mut lease = manager
            .try_acquire("lifecycle", Duration::from_secs(2))
            .await
            .expect("redis acquire")
            .expect("lease available");
        let token = lease.fencing_token();
        assert!(
            manager
                .try_acquire("lifecycle", Duration::from_secs(2))
                .await
                .expect("redis contention")
                .is_none()
        );
        assert_eq!(
            manager
                .inspect("lifecycle")
                .await
                .expect("redis inspect")
                .expect("active lease")
                .fencing_token,
            token
        );
        assert!(
            lease
                .renew(Duration::from_millis(300))
                .await
                .expect("redis renew")
        );
        assert_eq!(lease.fencing_token(), token);

        let mut stale = lease.clone();
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert!(
            manager
                .inspect("lifecycle")
                .await
                .expect("redis inspect")
                .is_none()
        );
        let replacement = manager
            .try_acquire("lifecycle", Duration::from_secs(2))
            .await
            .expect("redis reacquire")
            .expect("expired lease reacquired");
        assert!(replacement.fencing_token() > token);
        assert!(
            !stale
                .renew(Duration::from_secs(2))
                .await
                .expect("stale renew")
        );
        let stale_for_release = stale.clone();
        assert!(!stale_for_release.release().await.expect("stale release"));
        assert_eq!(
            manager
                .inspect("lifecycle")
                .await
                .expect("redis inspect")
                .expect("replacement active")
                .fencing_token,
            replacement.fencing_token()
        );
        assert!(replacement.release().await.expect("release replacement"));

        let released = manager
            .try_acquire("released", Duration::from_secs(2))
            .await
            .expect("redis acquire")
            .expect("lease available");
        let released_token = released.fencing_token();
        assert!(released.release().await.expect("release"));
        let again = manager
            .try_acquire("released", Duration::from_secs(2))
            .await
            .expect("redis acquire")
            .expect("released lease reacquired");
        assert!(again.fencing_token() > released_token);
        assert!(again.release().await.expect("release"));
    }

    #[tokio::test]
    async fn redis_lease_rejects_wrong_owner_and_stale_token() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let backend = RedisLeaseBackend::connect_with_prefix(&url, unique_prefix("stale"))
            .await
            .expect("redis lease backend");
        let ttl = Duration::from_secs(2);
        let active = backend
            .try_acquire("protected", "owner-a", ttl)
            .await
            .expect("acquire")
            .expect("lease available");
        let token = active.fencing_token;
        assert!(
            backend
                .renew("protected", "owner-b", token, ttl)
                .await
                .expect("renew")
                .is_none()
        );
        assert!(
            backend
                .renew("protected", "owner-a", token + 1, ttl)
                .await
                .expect("renew")
                .is_none()
        );
        assert!(
            !backend
                .release("protected", "owner-b", token)
                .await
                .expect("release")
        );
        assert!(
            !backend
                .release("protected", "owner-a", token + 1)
                .await
                .expect("release")
        );
        let current = backend
            .inspect("protected")
            .await
            .expect("inspect")
            .expect("still active");
        assert_eq!(current.fencing_token, token);
        assert!(
            backend
                .release("protected", "owner-a", token)
                .await
                .expect("release")
        );
        assert!(
            backend
                .inspect("protected")
                .await
                .expect("inspect")
                .is_none()
        );
    }

    #[tokio::test]
    async fn redis_concurrent_acquisitions_have_one_winner() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let backend = RedisLeaseBackend::connect_with_prefix(&url, unique_prefix("concurrent"))
            .await
            .expect("redis lease backend");
        let manager = LeaseManager::new(backend);
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let manager = manager.clone();
            tasks.push(tokio::spawn(async move {
                manager
                    .try_acquire("contended", Duration::from_secs(2))
                    .await
            }));
        }
        let mut winners = Vec::new();
        for task in tasks {
            if let Some(lease) = task.await.expect("join").expect("acquire") {
                winners.push(lease);
            }
        }
        assert_eq!(winners.len(), 1, "exactly one acquisition may win");
        let winner = winners.pop().expect("winner");
        let token = winner.fencing_token();
        assert!(winner.release().await.expect("release"));
        let next = manager
            .try_acquire("contended", Duration::from_secs(2))
            .await
            .expect("reacquire")
            .expect("released lease available");
        assert!(next.fencing_token() > token);
        assert!(next.release().await.expect("release"));
    }
}
