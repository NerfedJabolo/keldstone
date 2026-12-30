//! Fixed-schema SQLx storage for `keldstone-auth-api-key`.

use keldstone_auth_api_key::{
    ApiKey, ApiKeyError, ApiKeyRecord, ApiKeyResult, ApiKeyStore, ApiKeyStoreFuture,
};
use sqlx::{Database as SqlxDatabase, Pool, Row};

const API_KEYS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_auth_api_keys (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
name VARCHAR(128) NOT NULL, \
owner_id VARCHAR(64), \
scopes TEXT NOT NULL, \
secret_hash VARCHAR(64) NOT NULL, \
created_at BIGINT NOT NULL, \
expires_at BIGINT, \
last_used_at BIGINT, \
revoked_at BIGINT)";

/// Fixed API-key table DDL.
pub const API_KEYS_SCHEMA_SQL: &[&str] = &[API_KEYS_DDL];

/// Create the fixed API-key table for any supported SQLx database.
pub async fn setup_api_keys<DB>(pool: &Pool<DB>) -> ApiKeyResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    for ddl in API_KEYS_SCHEMA_SQL {
        sqlx::query(*ddl)
            .execute(pool)
            .await
            .map_err(|_| ApiKeyError::new("api key schema setup failed"))?;
    }
    Ok(())
}

/// Create the API-key table on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_api_keys_sqlite(pool: &sqlx::SqlitePool) -> ApiKeyResult<()> {
    setup_api_keys(pool).await
}

/// Create the API-key table on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_api_keys_postgres(pool: &sqlx::PgPool) -> ApiKeyResult<()> {
    setup_api_keys(pool).await
}

/// Create the API-key table on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_api_keys_mysql(pool: &sqlx::MySqlPool) -> ApiKeyResult<()> {
    setup_api_keys(pool).await
}

/// A fixed-schema SQLx implementation of `ApiKeyStore`.
pub struct SqlxApiKeyStore<DB: SqlxDatabase> {
    pool: Pool<DB>,
}

impl<DB: SqlxDatabase> Clone for SqlxApiKeyStore<DB> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB: SqlxDatabase> SqlxApiKeyStore<DB> {
    /// Wrap an application-owned SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Borrow the pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }
}

fn scopes_to_text(scopes: &[String]) -> String {
    scopes.join("\n")
}

fn scopes_from_text(text: &str) -> Vec<String> {
    text.lines()
        .filter(|scope| !scope.is_empty())
        .map(str::to_owned)
        .collect()
}

fn store_error(_error: sqlx::Error) -> ApiKeyError {
    ApiKeyError::new("api key store operation failed")
}

impl<DB> ApiKeyStore for SqlxApiKeyStore<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<String>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<i64>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    fn create<'a>(&'a self, record: ApiKeyRecord) -> ApiKeyStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = super::query::<DB>(
                "INSERT INTO keldstone_auth_api_keys \
                 (id, name, owner_id, scopes, secret_hash, created_at, expires_at, last_used_at, revoked_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(record.key.id)
                .bind(record.key.name)
                .bind(record.key.owner_id)
                .bind(scopes_to_text(&record.key.scopes))
                .bind(record.secret_hash)
                .bind(as_i64(record.key.created_at))
                .bind(record.key.expires_at.map(as_i64))
                .bind(record.key.last_used_at.map(as_i64))
                .bind(record.key.revoked_at.map(as_i64))
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn find<'a>(&'a self, id: &'a str) -> ApiKeyStoreFuture<'a, Option<ApiKeyRecord>> {
        Box::pin(async move {
            let sql = super::query::<DB>(
                "SELECT id, name, owner_id, scopes, secret_hash, created_at, expires_at, \
                 last_used_at, revoked_at FROM keldstone_auth_api_keys WHERE id = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| record_from_row::<DB>(&row)).transpose()
        })
    }

    fn revoke<'a>(&'a self, id: &'a str, at: u64) -> ApiKeyStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = super::query::<DB>(
                "UPDATE keldstone_auth_api_keys SET revoked_at = ? WHERE id = ?",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(as_i64(at))
                .bind(id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn list_for_owner<'a>(&'a self, owner_id: &'a str) -> ApiKeyStoreFuture<'a, Vec<ApiKey>> {
        Box::pin(async move {
            let sql = super::query::<DB>(
                "SELECT id, name, owner_id, scopes, secret_hash, created_at, expires_at, \
                 last_used_at, revoked_at FROM keldstone_auth_api_keys \
                 WHERE owner_id = ? ORDER BY created_at DESC",
            );
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(owner_id.to_owned())
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)?;
            let mut keys = Vec::with_capacity(rows.len());
            for row in rows {
                keys.push(record_from_row::<DB>(&row)?.key);
            }
            Ok(keys)
        })
    }

    fn touch_last_used<'a>(&'a self, id: &'a str, at: u64) -> ApiKeyStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = super::query::<DB>(
                "UPDATE keldstone_auth_api_keys SET last_used_at = ? WHERE id = ?",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(as_i64(at))
                .bind(id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }
}

fn record_from_row<DB: SqlxDatabase>(row: &DB::Row) -> ApiKeyResult<ApiKeyRecord>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<DB::Row>,
{
    Ok(ApiKeyRecord {
        key: ApiKey {
            id: row.try_get(0).map_err(store_error)?,
            name: row.try_get(1).map_err(store_error)?,
            owner_id: row.try_get(2).map_err(store_error)?,
            scopes: scopes_from_text(&row.try_get::<String, _>(3).map_err(store_error)?),
            created_at: as_u64(row.try_get::<i64, _>(5).map_err(store_error)?),
            expires_at: row
                .try_get::<Option<i64>, _>(6)
                .map_err(store_error)?
                .map(as_u64),
            last_used_at: row
                .try_get::<Option<i64>, _>(7)
                .map_err(store_error)?
                .map(as_u64),
            revoked_at: row
                .try_get::<Option<i64>, _>(8)
                .map_err(store_error)?
                .map(as_u64),
        },
        secret_hash: row.try_get(4).map_err(store_error)?,
    })
}

fn as_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn as_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use keldstone_auth_api_key::ApiKeyService;
    use sqlx::sqlite::SqlitePoolOptions;

    #[tokio::test]
    async fn sqlite_api_key_store_round_trips_service_operations() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        setup_api_keys_sqlite(&pool).await.unwrap();
        let service = ApiKeyService::new(SqlxApiKeyStore::new(pool));
        let created = service
            .issue(Some("user-1"), "CI", &["read".to_owned()], None)
            .await
            .unwrap();
        assert_eq!(service.list("user-1").await.unwrap().len(), 1);
        assert!(service.verify(&created.token).await.is_ok());
        service.revoke("user-1", &created.key.id).await.unwrap();
        assert!(service.verify(&created.token).await.is_err());
    }
}
