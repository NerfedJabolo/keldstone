//! Fixed-schema SQLx storage for per-account login lockout state.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone_auth_session::{
    AuthError, AuthResult, LoginLockoutFuture, LoginLockoutState, LoginLockoutStore,
};
use sqlx::{Database as SqlxDatabase, Pool, Row};

pub(crate) const LOCKOUT_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_auth_lockouts (\
account_key VARCHAR(64) PRIMARY KEY NOT NULL, \
failures BIGINT NOT NULL, \
window_started_at BIGINT NOT NULL, \
locked_until BIGINT)";

/// Fixed login-lockout table DDL.
pub const AUTH_LOCKOUT_SCHEMA_SQL: &[&str] = &[LOCKOUT_DDL];

/// Create the fixed login-lockout table for any supported SQLx database.
pub async fn setup_lockout<DB>(pool: &Pool<DB>) -> AuthResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    for ddl in AUTH_LOCKOUT_SCHEMA_SQL {
        sqlx::query(*ddl)
            .execute(pool)
            .await
            .map_err(|_| AuthError::internal("login lockout schema setup failed"))?;
    }
    Ok(())
}

/// Create the login-lockout table on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_lockout_sqlite(pool: &sqlx::SqlitePool) -> AuthResult<()> {
    setup_lockout(pool).await
}

/// Create the login-lockout table on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_lockout_postgres(pool: &sqlx::PgPool) -> AuthResult<()> {
    setup_lockout(pool).await
}

/// Create the login-lockout table on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_lockout_mysql(pool: &sqlx::MySqlPool) -> AuthResult<()> {
    setup_lockout(pool).await
}

/// A fixed-schema SQLx implementation of `LoginLockoutStore`.
///
/// Use this store with
/// [`AuthService::with_login_throttle`](keldstone_auth_session::AuthService::with_login_throttle).
/// Row keys are opaque SHA-256 account keys produced by `keldstone-auth-session`;
/// the table holds only failure counters and timestamps.
pub struct SqlxLoginLockoutStore<DB: SqlxDatabase> {
    pool: Pool<DB>,
}

impl<DB: SqlxDatabase> Clone for SqlxLoginLockoutStore<DB> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB: SqlxDatabase> SqlxLoginLockoutStore<DB> {
    /// Create a store from an application-owned SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Alias for [`SqlxLoginLockoutStore::new`].
    pub fn from_pool(pool: Pool<DB>) -> Self {
        Self::new(pool)
    }

    /// Borrow the pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }
}

impl<DB> LoginLockoutStore for SqlxLoginLockoutStore<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<i64>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    fn load<'a>(
        &'a self,
        account_key: &'a str,
    ) -> LoginLockoutFuture<'a, Option<LoginLockoutState>> {
        Box::pin(async move {
            let sql = super::query::<DB>(
                "SELECT failures, window_started_at, locked_until \
                 FROM keldstone_auth_lockouts WHERE account_key = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(account_key.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(super::store_error)?;
            row.map(|row| -> AuthResult<LoginLockoutState> {
                let failures: i64 = row.try_get(0).map_err(super::store_error)?;
                let window_started_at: i64 = row.try_get(1).map_err(super::store_error)?;
                let locked_until: Option<i64> = row.try_get(2).map_err(super::store_error)?;
                Ok(LoginLockoutState {
                    failures: u32::try_from(failures).unwrap_or(u32::MAX),
                    window_started_at: from_millis(window_started_at),
                    locked_until: locked_until.map(from_millis),
                })
            })
            .transpose()
        })
    }

    fn save<'a>(
        &'a self,
        account_key: &'a str,
        state: LoginLockoutState,
    ) -> LoginLockoutFuture<'a, ()> {
        Box::pin(async move {
            // SQLite, PostgreSQL, and MySQL spell upserts differently. A
            // delete-and-insert keeps the store generic; concurrent attempts
            // may race, and the last write wins.
            let delete =
                super::query::<DB>("DELETE FROM keldstone_auth_lockouts WHERE account_key = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(delete.as_str()))
                .bind(account_key.to_owned())
                .execute(&self.pool)
                .await
                .map_err(super::store_error)?;
            let insert = super::query::<DB>(
                "INSERT INTO keldstone_auth_lockouts \
                 (account_key, failures, window_started_at, locked_until) \
                 VALUES (?, ?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(insert.as_str()))
                .bind(account_key.to_owned())
                .bind(i64::from(state.failures))
                .bind(super::to_millis(state.window_started_at))
                .bind(state.locked_until.map(super::to_millis))
                .execute(&self.pool)
                .await
                .map_err(super::store_error)?;
            Ok(())
        })
    }

    fn clear<'a>(&'a self, account_key: &'a str) -> LoginLockoutFuture<'a, ()> {
        Box::pin(async move {
            let sql =
                super::query::<DB>("DELETE FROM keldstone_auth_lockouts WHERE account_key = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(account_key.to_owned())
                .execute(&self.pool)
                .await
                .map_err(super::store_error)?;
            Ok(())
        })
    }
}

fn from_millis(millis: i64) -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_millis(
            u64::try_from(millis).unwrap_or_default(),
        ))
        .unwrap_or(UNIX_EPOCH)
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use keldstone_auth_session::{AuthService, LoginThrottleConfig};
    use sqlx::sqlite::SqlitePoolOptions;

    use super::*;
    use crate::SqlxAuthStore;

    #[tokio::test]
    async fn sqlite_lockout_store_round_trips_state() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("sqlite");
        setup_lockout_sqlite(&pool).await.expect("setup lockout");
        // Setup is idempotent.
        setup_lockout_sqlite(&pool)
            .await
            .expect("setup lockout again");
        let store = SqlxLoginLockoutStore::new(pool);
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let state = LoginLockoutState {
            failures: 3,
            window_started_at: now,
            locked_until: Some(now + Duration::from_secs(120)),
        };
        store.save("account-key", state).await.expect("save");
        let loaded = store
            .load("account-key")
            .await
            .expect("load")
            .expect("state");
        assert_eq!(loaded, state);
        store.clear("account-key").await.expect("clear");
        assert!(
            store
                .load("account-key")
                .await
                .expect("load after clear")
                .is_none()
        );
    }

    #[tokio::test]
    async fn sqlite_lockout_store_blocks_auth_service_logins() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("sqlite");
        crate::setup_sqlite(&pool).await.expect("auth setup");
        let service = AuthService::new(SqlxAuthStore::new(pool.clone())).with_login_throttle(
            SqlxLoginLockoutStore::new(pool),
            LoginThrottleConfig::new(2, Duration::from_secs(60), Duration::from_secs(120)),
        );
        service
            .register("locked@example.com", "password123")
            .await
            .expect("register");
        for _ in 0..2 {
            let error = service
                .login("locked@example.com", "wrong-password")
                .await
                .expect_err("invalid credentials");
            assert_eq!(error.status().as_u16(), 401);
        }
        let error = service
            .login("locked@example.com", "password123")
            .await
            .expect_err("locked");
        assert_eq!(error.status().as_u16(), 429);
        assert!(error.retry_after().is_some());
    }
}
