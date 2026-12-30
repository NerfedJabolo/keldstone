//! PostgreSQL-backed leases stored in a bounded lease table.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sqlx::postgres::{PgPoolOptions, PgRow};
use sqlx::{PgPool, Row};

use crate::backend::{LeaseBackend, LeaseFuture, LeaseStatus};
use crate::validation::{
    DEFAULT_NAMESPACE, normalize_namespace, ttl_millis, validate_name, validate_owner,
};
use crate::{LeaseError, LeaseResult};

/// SQL that creates the PostgreSQL lease table when missing.
///
/// The table stores one row per active lease. Fencing tokens come from
/// [`POSTGRES_LEASE_SEQUENCE_SQL`], so deleting released or expired rows does
/// not reset token monotonicity.
pub const POSTGRES_LEASE_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_leases (
    namespace VARCHAR(64) NOT NULL,
    name VARCHAR(200) NOT NULL,
    owner VARCHAR(64) NOT NULL,
    fencing_token BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    PRIMARY KEY (namespace, name)
)
"#;

/// SQL that creates the PostgreSQL fencing-token sequence when missing.
///
/// Do not drop or reset this sequence while old fencing tokens may still be
/// recognized by downstream resources.
pub const POSTGRES_LEASE_SEQUENCE_SQL: &str =
    "CREATE SEQUENCE IF NOT EXISTS keldstone_lease_token_seq";

const ACQUIRE_SQL: &str = r#"
INSERT INTO keldstone_leases (namespace, name, owner, fencing_token, expires_at)
VALUES (
    $1,
    $2,
    $3,
    nextval('keldstone_lease_token_seq'),
    (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::BIGINT + $4
)
ON CONFLICT (namespace, name) DO UPDATE
SET owner = EXCLUDED.owner,
    fencing_token = nextval('keldstone_lease_token_seq'),
    expires_at = EXCLUDED.expires_at
WHERE keldstone_leases.expires_at <= (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::BIGINT
RETURNING fencing_token, expires_at
"#;

const RENEW_SQL: &str = r#"
UPDATE keldstone_leases
SET expires_at = (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::BIGINT + $5
WHERE namespace = $1
  AND name = $2
  AND owner = $3
  AND fencing_token = $4
  AND expires_at > (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::BIGINT
RETURNING fencing_token, expires_at
"#;

const RELEASE_SQL: &str = r#"
DELETE FROM keldstone_leases
WHERE namespace = $1
  AND name = $2
  AND owner = $3
  AND fencing_token = $4
  AND expires_at > (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::BIGINT
"#;

const INSPECT_SQL: &str = r#"
SELECT fencing_token, expires_at
FROM keldstone_leases
WHERE namespace = $1
  AND name = $2
  AND expires_at > (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::BIGINT
"#;

const PURGE_SQL: &str = r#"
DELETE FROM keldstone_leases
WHERE namespace = $1
  AND expires_at <= (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::BIGINT
"#;

/// PostgreSQL-backed lease backend using short-lived row operations.
///
/// This backend deliberately uses a lease table instead of PostgreSQL session
/// advisory locks. Advisory locks are tied to one database session: holding
/// one across a lease would pin a pooled connection for the lease lifetime,
/// and a dropped connection would release it immediately. The table lets every
/// operation use any pool connection, keeps expiry independent of connection
/// lifetime, and stores fencing tokens in a durable sequence. An abrupt process
/// crash therefore leaves the lease in place until it expires; call
/// [`Lease::release`](crate::Lease::release) during graceful shutdown.
///
/// Server-side `clock_timestamp()` is authoritative for expiry. The `connect`
/// helpers create the table and sequence and use a four-connection pool; wrap
/// an application pool with [`PostgresLeaseBackend::new`] when the application
/// owns TLS, pool sizing, or schema migrations. The `connect` helpers do not
/// enable SQLx TLS features themselves.
#[derive(Clone)]
pub struct PostgresLeaseBackend {
    pool: PgPool,
    namespace: String,
}

impl PostgresLeaseBackend {
    /// Connect to PostgreSQL, ensure the schema exists, and use the default
    /// namespace.
    pub async fn connect(url: &str) -> LeaseResult<Self> {
        Self::connect_with_namespace(url, DEFAULT_NAMESPACE).await
    }

    /// Connect to PostgreSQL, ensure the schema exists, and use a custom
    /// namespace.
    ///
    /// Trailing colons are removed. The namespace is isolated in the primary
    /// key but shares the fencing sequence with other namespaces. An invalid
    /// namespace is rejected before a connection is attempted.
    pub async fn connect_with_namespace(
        url: &str,
        namespace: impl Into<String>,
    ) -> LeaseResult<Self> {
        let namespace = normalize_namespace(namespace)?;
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect(url)
            .await
            .map_err(|_| LeaseError::Backend("postgres connect"))?;
        Self::initialize_schema(&pool).await?;
        Ok(Self { pool, namespace })
    }

    /// Wrap an application-owned PostgreSQL pool with the default namespace.
    ///
    /// This constructor does not run DDL. Call
    /// [`PostgresLeaseBackend::initialize_schema`] or apply
    /// [`POSTGRES_LEASE_TABLE_SQL`] and [`POSTGRES_LEASE_SEQUENCE_SQL`] through
    /// the application migration system first.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            namespace: DEFAULT_NAMESPACE.to_owned(),
        }
    }

    /// Wrap an application-owned PostgreSQL pool with a custom namespace.
    ///
    /// This constructor does not run DDL; see [`PostgresLeaseBackend::new`].
    pub fn with_namespace(pool: PgPool, namespace: impl Into<String>) -> LeaseResult<Self> {
        Ok(Self {
            pool,
            namespace: normalize_namespace(namespace)?,
        })
    }

    /// Create the PostgreSQL lease table and fencing sequence when missing.
    ///
    /// The database role needs `CREATE` privileges unless the objects already
    /// exist and are owned by another role. Use the SQL constants from an
    /// application migration for least-privilege deployments.
    pub async fn initialize_schema(pool: &PgPool) -> LeaseResult<()> {
        sqlx::query(POSTGRES_LEASE_SEQUENCE_SQL)
            .execute(pool)
            .await
            .map_err(|_| LeaseError::Backend("postgres schema"))?;
        sqlx::query(POSTGRES_LEASE_TABLE_SQL)
            .execute(pool)
            .await
            .map_err(|_| LeaseError::Backend("postgres schema"))?;
        Ok(())
    }

    /// Delete expired rows in this backend's namespace and return the count.
    ///
    /// Fencing tokens come from a sequence, so deleting expired rows is safe
    /// for monotonicity. Avoid deleting active lease rows.
    pub async fn purge_expired(&self) -> LeaseResult<u64> {
        let result = sqlx::query(PURGE_SQL)
            .bind(&self.namespace)
            .execute(&self.pool)
            .await
            .map_err(|_| LeaseError::Backend("postgres purge"))?;
        Ok(result.rows_affected())
    }
}

impl LeaseBackend for PostgresLeaseBackend {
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
            let row = sqlx::query(ACQUIRE_SQL)
                .bind(&self.namespace)
                .bind(name)
                .bind(owner)
                .bind(ttl_ms)
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| LeaseError::Backend("postgres acquire"))?;
            row.map(|row| status_from_row(&row, "postgres acquire"))
                .transpose()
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
            let Ok(fencing_token) = i64::try_from(fencing_token) else {
                return Ok(None);
            };
            let row = sqlx::query(RENEW_SQL)
                .bind(&self.namespace)
                .bind(name)
                .bind(owner)
                .bind(fencing_token)
                .bind(ttl_ms)
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| LeaseError::Backend("postgres renew"))?;
            row.map(|row| status_from_row(&row, "postgres renew"))
                .transpose()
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
            let Ok(fencing_token) = i64::try_from(fencing_token) else {
                return Ok(false);
            };
            let result = sqlx::query(RELEASE_SQL)
                .bind(&self.namespace)
                .bind(name)
                .bind(owner)
                .bind(fencing_token)
                .execute(&self.pool)
                .await
                .map_err(|_| LeaseError::Backend("postgres release"))?;
            Ok(result.rows_affected() == 1)
        })
    }

    fn inspect<'a>(&'a self, name: &'a str) -> LeaseFuture<'a, Option<LeaseStatus>> {
        Box::pin(async move {
            validate_name(name)?;
            let row = sqlx::query(INSPECT_SQL)
                .bind(&self.namespace)
                .bind(name)
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| LeaseError::Backend("postgres inspect"))?;
            row.map(|row| status_from_row(&row, "postgres inspect"))
                .transpose()
        })
    }
}

fn status_from_row(row: &PgRow, operation: &'static str) -> LeaseResult<LeaseStatus> {
    let fencing_token: i64 = row
        .try_get("fencing_token")
        .map_err(|_| LeaseError::Backend(operation))?;
    let expires_at_ms: i64 = row
        .try_get("expires_at")
        .map_err(|_| LeaseError::Backend(operation))?;
    let fencing_token = u64::try_from(fencing_token).map_err(|_| LeaseError::Backend(operation))?;
    let expires_at =
        system_time_from_unix_millis(expires_at_ms).ok_or(LeaseError::Backend(operation))?;
    Ok(LeaseStatus {
        fencing_token,
        expires_at,
    })
}

fn system_time_from_unix_millis(millis: i64) -> Option<SystemTime> {
    let millis = u64::try_from(millis).ok()?;
    UNIX_EPOCH.checked_add(Duration::from_millis(millis))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use crate::{LeaseBackend, LeaseError, LeaseManager};

    use super::PostgresLeaseBackend;

    fn unique_namespace(label: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        format!("keldstone_lease_{label}_{}_{nanos}", std::process::id())
    }

    #[tokio::test]
    async fn invalid_namespace_is_rejected_before_connecting() {
        let result = PostgresLeaseBackend::connect_with_namespace(
            "postgres://127.0.0.1:1/keldstone",
            "bad namespace",
        )
        .await;
        assert_eq!(result.err(), Some(LeaseError::InvalidNamespace));
    }

    #[tokio::test]
    async fn postgres_lease_lifecycle_when_url_is_available() {
        let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
            return;
        };
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let namespace = format!("keldstone_lease_test_{}_{nanos}", std::process::id());
        let backend = PostgresLeaseBackend::connect_with_namespace(&url, namespace)
            .await
            .expect("postgres lease backend");
        let manager = LeaseManager::new(backend.clone());

        let mut lease = manager
            .try_acquire("lifecycle", Duration::from_secs(2))
            .await
            .expect("postgres acquire")
            .expect("lease available");
        let token = lease.fencing_token();
        assert!(
            manager
                .try_acquire("lifecycle", Duration::from_secs(2))
                .await
                .expect("postgres contention")
                .is_none()
        );
        assert_eq!(
            manager
                .inspect("lifecycle")
                .await
                .expect("postgres inspect")
                .expect("active lease")
                .fencing_token,
            token
        );
        assert!(
            lease
                .renew(Duration::from_millis(300))
                .await
                .expect("postgres renew")
        );
        assert_eq!(lease.fencing_token(), token);

        let mut stale = lease.clone();
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert!(
            manager
                .inspect("lifecycle")
                .await
                .expect("postgres inspect")
                .is_none()
        );
        let replacement = manager
            .try_acquire("lifecycle", Duration::from_secs(2))
            .await
            .expect("postgres reacquire")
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
                .expect("postgres inspect")
                .expect("replacement active")
                .fencing_token,
            replacement.fencing_token()
        );
        assert!(replacement.release().await.expect("release replacement"));

        let released = manager
            .try_acquire("released", Duration::from_secs(2))
            .await
            .expect("postgres acquire")
            .expect("lease available");
        let released_token = released.fencing_token();
        assert!(released.release().await.expect("release"));
        let again = manager
            .try_acquire("released", Duration::from_secs(2))
            .await
            .expect("postgres acquire")
            .expect("released lease reacquired");
        assert!(again.fencing_token() > released_token);
        assert!(again.release().await.expect("release"));

        let purged_lease = manager
            .try_acquire("purged", Duration::from_millis(100))
            .await
            .expect("postgres acquire")
            .expect("lease available");
        let purged_token = purged_lease.fencing_token();
        tokio::time::sleep(Duration::from_millis(150)).await;
        let purged = backend.purge_expired().await.expect("postgres purge");
        assert!(purged >= 1);
        let reacquired = manager
            .try_acquire("purged", Duration::from_secs(2))
            .await
            .expect("postgres reacquire")
            .expect("purged lease reacquired");
        assert!(reacquired.fencing_token() > purged_token);
        assert!(reacquired.release().await.expect("release"));
    }

    #[tokio::test]
    async fn postgres_lease_rejects_wrong_owner_and_stale_token() {
        let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
            return;
        };
        let backend = PostgresLeaseBackend::connect_with_namespace(&url, unique_namespace("stale"))
            .await
            .expect("postgres lease backend");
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
    async fn postgres_concurrent_acquisitions_have_one_winner() {
        let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
            return;
        };
        let backend =
            PostgresLeaseBackend::connect_with_namespace(&url, unique_namespace("concurrent"))
                .await
                .expect("postgres lease backend");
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
