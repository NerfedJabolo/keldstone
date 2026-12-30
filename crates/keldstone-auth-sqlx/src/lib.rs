//! SQLx-backed fixed-schema auth stores for `keldstone-auth-session`.
//!
//! Applications may use these fixed tables directly or implement
//! `AuthStore` against their own user schema. The store is generic over
//! SQLite, PostgreSQL, and MySQL using the workspace SQLx 0.9 family.
//!
//! The optional `lockout` feature adds a fixed `keldstone_auth_lockouts` table,
//! setup helpers, and `SqlxLoginLockoutStore` for per-account login
//! throttling. Account keys are opaque SHA-256 hashes; the table stores only
//! failure counters and timestamps.

use std::time::{SystemTime, UNIX_EPOCH};

use keldstone_auth_session::{
    AuthError, AuthResult, AuthStore, AuthStoreFuture, AuthToken, AuthUser, TokenPurpose,
};
use sqlx::{Database as SqlxDatabase, Pool, Row};

#[cfg(feature = "api-keys")]
mod api_keys;
#[cfg(feature = "lockout")]
mod lockout;
#[cfg(all(feature = "api-keys", feature = "mysql"))]
pub use api_keys::setup_api_keys_mysql;
#[cfg(all(feature = "api-keys", feature = "postgres"))]
pub use api_keys::setup_api_keys_postgres;
#[cfg(all(feature = "api-keys", feature = "sqlite"))]
pub use api_keys::setup_api_keys_sqlite;
#[cfg(feature = "api-keys")]
pub use api_keys::{API_KEYS_SCHEMA_SQL, SqlxApiKeyStore, setup_api_keys};
#[cfg(all(feature = "lockout", feature = "mysql"))]
pub use lockout::setup_lockout_mysql;
#[cfg(all(feature = "lockout", feature = "postgres"))]
pub use lockout::setup_lockout_postgres;
#[cfg(all(feature = "lockout", feature = "sqlite"))]
pub use lockout::setup_lockout_sqlite;
#[cfg(feature = "lockout")]
pub use lockout::{AUTH_LOCKOUT_SCHEMA_SQL, SqlxLoginLockoutStore, setup_lockout};

const USERS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_auth_users (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
email VARCHAR(320) NOT NULL UNIQUE, \
email_verified BIGINT NOT NULL, \
password_hash TEXT, \
roles TEXT NOT NULL)";

const TOKENS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_auth_tokens (\
token_hash VARCHAR(64) PRIMARY KEY NOT NULL, \
user_id VARCHAR(64) NOT NULL, \
purpose VARCHAR(32) NOT NULL, \
expires_at BIGINT NOT NULL)";

const REMEMBER_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_auth_remember (\
token_hash VARCHAR(64) PRIMARY KEY NOT NULL, \
user_id VARCHAR(64) NOT NULL, \
expires_at BIGINT NOT NULL)";

const SESSIONS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_auth_sessions (\
session_id VARCHAR(255) PRIMARY KEY NOT NULL, \
user_id VARCHAR(64) NOT NULL, \
expires_at BIGINT NOT NULL)";

const IDENTITIES_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_auth_identities (\
provider VARCHAR(64) NOT NULL, \
subject VARCHAR(255) NOT NULL, \
user_id VARCHAR(64) NOT NULL, \
PRIMARY KEY (provider, subject))";

/// Fixed auth table DDL in creation order.
///
/// The same statements work on SQLite, PostgreSQL, and MySQL. Applications
/// that manage migrations themselves can append these statements or execute
/// them through [`setup`]; lockout and API-key tables are exposed by their
/// feature-gated setup helpers as `AUTH_LOCKOUT_SCHEMA_SQL` and
/// `API_KEYS_SCHEMA_SQL`.
pub const AUTH_SCHEMA_SQL: &[&str] = &[
    USERS_DDL,
    TOKENS_DDL,
    REMEMBER_DDL,
    SESSIONS_DDL,
    IDENTITIES_DDL,
];

/// Create the fixed auth tables for any supported SQLx database.
pub async fn setup<DB>(pool: &Pool<DB>) -> AuthResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    for ddl in AUTH_SCHEMA_SQL {
        sqlx::query(*ddl)
            .execute(pool)
            .await
            .map_err(|_| AuthError::internal("auth schema setup failed"))?;
    }
    #[cfg(feature = "lockout")]
    lockout::setup_lockout(pool).await?;
    Ok(())
}

/// Create the SQLite auth schema.
#[cfg(feature = "sqlite")]
pub async fn setup_sqlite(pool: &sqlx::SqlitePool) -> AuthResult<()> {
    setup(pool).await
}

/// Create the PostgreSQL auth schema.
#[cfg(feature = "postgres")]
pub async fn setup_postgres(pool: &sqlx::PgPool) -> AuthResult<()> {
    setup(pool).await
}

/// Create the MySQL auth schema.
#[cfg(feature = "mysql")]
pub async fn setup_mysql(pool: &sqlx::MySqlPool) -> AuthResult<()> {
    setup(pool).await
}

/// A fixed-schema SQLx implementation of `AuthStore`.
pub struct SqlxAuthStore<DB>
where
    DB: SqlxDatabase,
{
    pool: Pool<DB>,
}

impl<DB> Clone for SqlxAuthStore<DB>
where
    DB: SqlxDatabase,
{
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB> SqlxAuthStore<DB>
where
    DB: SqlxDatabase,
{
    /// Create a store from an application-owned SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Alias for [`SqlxAuthStore::new`].
    pub fn from_pool(pool: Pool<DB>) -> Self {
        Self::new(pool)
    }

    /// Borrow the pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }
}

impl<DB> AuthStore for SqlxAuthStore<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<String>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    fn find_by_email<'a>(&'a self, email: &'a str) -> AuthStoreFuture<'a, Option<AuthUser>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT id, email, email_verified, password_hash, roles \
                 FROM keldstone_auth_users WHERE email = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(email.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| user_from_row::<DB>(&row)).transpose()
        })
    }

    fn find_by_id<'a>(&'a self, user_id: &'a str) -> AuthStoreFuture<'a, Option<AuthUser>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT id, email, email_verified, password_hash, roles \
                 FROM keldstone_auth_users WHERE id = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| user_from_row::<DB>(&row)).transpose()
        })
    }

    fn create_user<'a>(
        &'a self,
        email: &'a str,
        password_hash: Option<&'a str>,
    ) -> AuthStoreFuture<'a, AuthUser> {
        Box::pin(async move {
            let id = uuid::Uuid::new_v4().to_string();
            let sql = query::<DB>(
                "INSERT INTO keldstone_auth_users \
                 (id, email, email_verified, password_hash, roles) VALUES (?, ?, 0, ?, '')",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id.clone())
                .bind(email.to_owned())
                .bind(password_hash.map(str::to_owned))
                .execute(&self.pool)
                .await
                .map_err(|_| AuthError::conflict("email is already registered"))?;
            Ok(AuthUser {
                id,
                email: email.to_owned(),
                email_verified: false,
                password_hash: password_hash.map(str::to_owned),
                roles: Vec::new(),
            })
        })
    }

    fn set_password_hash<'a>(
        &'a self,
        user_id: &'a str,
        password_hash: &'a str,
    ) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>("UPDATE keldstone_auth_users SET password_hash = ? WHERE id = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(password_hash.to_owned())
                .bind(user_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn mark_email_verified<'a>(&'a self, user_id: &'a str) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql =
                query::<DB>("UPDATE keldstone_auth_users SET email_verified = 1 WHERE id = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn find_external_identity<'a>(
        &'a self,
        provider: &'a str,
        subject: &'a str,
    ) -> AuthStoreFuture<'a, Option<String>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT user_id FROM keldstone_auth_identities \
                 WHERE provider = ? AND subject = ?",
            );
            sqlx::query_scalar::<DB, String>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(provider.to_owned())
                .bind(subject.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)
        })
    }

    fn link_external_identity<'a>(
        &'a self,
        provider: &'a str,
        subject: &'a str,
        user_id: &'a str,
    ) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "INSERT INTO keldstone_auth_identities (provider, subject, user_id) \
                 VALUES (?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(provider.to_owned())
                .bind(subject.to_owned())
                .bind(user_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(|_| AuthError::conflict("external identity is already linked"))?;
            Ok(())
        })
    }

    fn store_token<'a>(&'a self, token: AuthToken) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "INSERT INTO keldstone_auth_tokens \
                 (token_hash, user_id, purpose, expires_at) VALUES (?, ?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(token.token_hash)
                .bind(token.user_id)
                .bind(token.purpose.as_str().to_owned())
                .bind(to_millis(token.expires_at))
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn consume_token<'a>(
        &'a self,
        token_hash: &'a str,
        purpose: TokenPurpose,
        now: SystemTime,
    ) -> AuthStoreFuture<'a, Option<String>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT user_id FROM keldstone_auth_tokens \
                 WHERE token_hash = ? AND purpose = ? AND expires_at > ?",
            );
            let user_id = sqlx::query_scalar::<DB, String>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(token_hash.to_owned())
                .bind(purpose.as_str().to_owned())
                .bind(to_millis(now))
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            if user_id.is_some() {
                let delete = query::<DB>("DELETE FROM keldstone_auth_tokens WHERE token_hash = ?");
                let _ = sqlx::query::<DB>(sqlx::AssertSqlSafe(delete.as_str()))
                    .bind(token_hash.to_owned())
                    .execute(&self.pool)
                    .await;
            }
            Ok(user_id)
        })
    }

    fn store_remember<'a>(
        &'a self,
        token_hash: &'a str,
        user_id: &'a str,
        expires_at: SystemTime,
    ) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "INSERT INTO keldstone_auth_remember (token_hash, user_id, expires_at) \
                 VALUES (?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(token_hash.to_owned())
                .bind(user_id.to_owned())
                .bind(to_millis(expires_at))
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn consume_remember<'a>(
        &'a self,
        token_hash: &'a str,
        now: SystemTime,
    ) -> AuthStoreFuture<'a, Option<String>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT user_id FROM keldstone_auth_remember WHERE token_hash = ? AND expires_at > ?",
            );
            let user_id = sqlx::query_scalar::<DB, String>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(token_hash.to_owned())
                .bind(to_millis(now))
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            if user_id.is_some() {
                let delete =
                    query::<DB>("DELETE FROM keldstone_auth_remember WHERE token_hash = ?");
                let _ = sqlx::query::<DB>(sqlx::AssertSqlSafe(delete.as_str()))
                    .bind(token_hash.to_owned())
                    .execute(&self.pool)
                    .await;
            }
            Ok(user_id)
        })
    }

    fn revoke_remember<'a>(&'a self, token_hash: &'a str) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>("DELETE FROM keldstone_auth_remember WHERE token_hash = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(token_hash.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn revoke_remember_for_user<'a>(&'a self, user_id: &'a str) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>("DELETE FROM keldstone_auth_remember WHERE user_id = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn record_session<'a>(
        &'a self,
        user_id: &'a str,
        session_id: &'a str,
        expires_at: SystemTime,
    ) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let delete = query::<DB>("DELETE FROM keldstone_auth_sessions WHERE session_id = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(delete.as_str()))
                .bind(session_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            let sql = query::<DB>(
                "INSERT INTO keldstone_auth_sessions (session_id, user_id, expires_at) \
                 VALUES (?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(session_id.to_owned())
                .bind(user_id.to_owned())
                .bind(to_millis(expires_at))
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn remove_session<'a>(&'a self, session_id: &'a str) -> AuthStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>("DELETE FROM keldstone_auth_sessions WHERE session_id = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(session_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn list_sessions<'a>(
        &'a self,
        user_id: &'a str,
        now: SystemTime,
    ) -> AuthStoreFuture<'a, Vec<String>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT session_id FROM keldstone_auth_sessions WHERE user_id = ? AND expires_at > ?",
            );
            sqlx::query_scalar::<DB, String>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user_id.to_owned())
                .bind(to_millis(now))
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)
        })
    }
}

fn user_from_row<DB>(row: &<DB as SqlxDatabase>::Row) -> AuthResult<AuthUser>
where
    DB: SqlxDatabase,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let roles: String = row.try_get(4).map_err(store_error)?;
    Ok(AuthUser {
        id: row.try_get(0).map_err(store_error)?,
        email: row.try_get(1).map_err(store_error)?,
        email_verified: row.try_get::<i64, _>(2).map_err(store_error)? != 0,
        password_hash: row.try_get(3).map_err(store_error)?,
        roles: roles
            .split(',')
            .map(str::trim)
            .filter(|role| !role.is_empty())
            .map(str::to_owned)
            .collect(),
    })
}

fn to_millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

fn query<DB: SqlxDatabase>(sql: &str) -> String {
    if DB::NAME != "PostgreSQL" {
        return sql.to_owned();
    }
    let mut output = String::with_capacity(sql.len() + 16);
    let mut parameter = 1_usize;
    for character in sql.chars() {
        if character == '?' {
            output.push('$');
            output.push_str(&parameter.to_string());
            parameter += 1;
        } else {
            output.push(character);
        }
    }
    output
}

fn store_error(_error: sqlx::Error) -> AuthError {
    AuthError::internal("auth SQLx store operation failed")
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use keldstone_auth_session::{AuthStore, MemoryAuthStore};
    use sqlx::sqlite::SqlitePoolOptions;

    use super::*;

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_store_round_trips_users_tokens_and_sessions() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("sqlite");
        setup_sqlite(&pool).await.expect("setup");
        let store = SqlxAuthStore::new(pool);
        let user = store
            .create_user("alice@example.com", Some("hash"))
            .await
            .expect("create");
        assert!(
            store
                .create_user("alice@example.com", Some("hash"))
                .await
                .is_err()
        );
        assert_eq!(
            store
                .find_by_email("alice@example.com")
                .await
                .expect("find")
                .expect("user")
                .id,
            user.id
        );
        store
            .store_token(AuthToken {
                token_hash: "token-hash".to_owned(),
                user_id: user.id.clone(),
                purpose: TokenPurpose::EmailVerification,
                expires_at: SystemTime::now() + std::time::Duration::from_secs(60),
            })
            .await
            .expect("token");
        assert_eq!(
            store
                .consume_token(
                    "token-hash",
                    TokenPurpose::EmailVerification,
                    SystemTime::now()
                )
                .await
                .expect("consume"),
            Some(user.id.clone())
        );
        store
            .record_session(
                &user.id,
                "session-a",
                SystemTime::now() + std::time::Duration::from_secs(60),
            )
            .await
            .expect("session");
        assert_eq!(
            store
                .list_sessions(&user.id, SystemTime::now())
                .await
                .expect("list"),
            vec!["session-a".to_owned()]
        );
        let _memory = MemoryAuthStore::new();
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn auth_service_uses_sqlx_store() {
        use keldstone_auth_session::AuthService;

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("sqlite");
        setup_sqlite(&pool).await.expect("setup");
        let service = AuthService::new(SqlxAuthStore::new(pool));
        let _user = service
            .register("bob@example.com", "password123")
            .await
            .expect("register");
        assert!(
            service
                .login("bob@example.com", "password123")
                .await
                .is_ok()
        );
    }
}
