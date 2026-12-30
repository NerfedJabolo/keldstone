//! SQLx-backed server-side session storage.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use keldstone::sessions::{SessionRecord, SessionStore, SessionStoreError, StoreFuture};
use keldstone_clock::{Clock, SystemClock};
use sqlx::{Database as SqlxDatabase, Pool, Row};

use crate::Database;

/// The fixed session table name.
pub const SESSIONS_TABLE: &str = "keldstone_sessions";

/// The table schema expected by [`SqlxSessionStore`].
///
/// The same DDL works on SQLite, PostgreSQL, and MySQL. Applications own
/// migrations and should create this table before serving sessions.
pub const CREATE_SESSIONS_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS keldstone_sessions (\
id VARCHAR(255) PRIMARY KEY NOT NULL, \
data TEXT NOT NULL, \
expires_at BIGINT NOT NULL)";

/// Fixed session schema statements.
pub const SESSIONS_SCHEMA_SQL: &[&str] = &[CREATE_SESSIONS_TABLE_SQL];

/// A SQLx session store using the fixed `keldstone_sessions` table.
///
/// Saving a session runs a transaction that deletes the old row and inserts the
/// new one, avoiding dialect-specific upsert syntax. Drivers remain selected by
/// the application's SQLx dependency; SQLite, PostgreSQL, and MySQL placeholder
/// styles are selected from the database driver at runtime.
pub struct SqlxSessionStore<DB>
where
    DB: SqlxDatabase,
{
    database: Database<DB>,
    clock: Arc<dyn Clock>,
}

impl<DB> Clone for SqlxSessionStore<DB>
where
    DB: SqlxDatabase,
{
    fn clone(&self) -> Self {
        Self {
            database: self.database.clone(),
            clock: Arc::clone(&self.clock),
        }
    }
}

impl<DB> std::fmt::Debug for SqlxSessionStore<DB>
where
    DB: SqlxDatabase,
{
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SqlxSessionStore")
            .field("database", &self.database)
            .finish()
    }
}

impl<DB> SqlxSessionStore<DB>
where
    DB: SqlxDatabase,
{
    /// Create a store from an application-owned [`Database`].
    pub fn new(database: Database<DB>) -> Self {
        Self {
            database,
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Create a store directly from an application-owned SQLx pool.
    pub fn from_pool(pool: Pool<DB>) -> Self {
        Self::new(Database::new(pool))
    }

    /// Use an injected clock for expiry checks and expired-row cleanup.
    ///
    /// Pass the same clock to [`Sessions::with_clock`](keldstone::sessions::Sessions::with_clock)
    /// so middleware expiry checks and this store agree on the current time.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Borrow the underlying database wrapper.
    pub fn database(&self) -> &Database<DB> {
        &self.database
    }

    /// Borrow the underlying SQLx pool.
    pub fn pool(&self) -> &Pool<DB> {
        self.database.pool()
    }
}

impl<DB> SqlxSessionStore<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> &'q str: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    /// Delete every session whose expiry has passed.
    ///
    /// Expired rows are already invisible to `load`, but periodic deletion keeps
    /// the table and its expiry index small.
    pub async fn purge_expired(&self) -> Result<(), SessionStoreError> {
        let pool = self.database.pool().clone();
        let now = unix_millis(self.clock.now());
        sqlx::query::<DB>(delete_expired_sql::<DB>())
            .bind(now)
            .execute(&pool)
            .await
            .map_err(|error| store_error("purge", error))?;
        Ok(())
    }
}

fn load_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "PostgreSQL" {
        "SELECT data, expires_at FROM keldstone_sessions WHERE id = $1"
    } else {
        "SELECT data, expires_at FROM keldstone_sessions WHERE id = ?"
    }
}

fn delete_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "PostgreSQL" {
        "DELETE FROM keldstone_sessions WHERE id = $1"
    } else {
        "DELETE FROM keldstone_sessions WHERE id = ?"
    }
}

fn delete_expired_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "PostgreSQL" {
        "DELETE FROM keldstone_sessions WHERE expires_at <= $1"
    } else {
        "DELETE FROM keldstone_sessions WHERE expires_at <= ?"
    }
}

fn insert_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "PostgreSQL" {
        "INSERT INTO keldstone_sessions (id, data, expires_at) VALUES ($1, $2, $3)"
    } else {
        "INSERT INTO keldstone_sessions (id, data, expires_at) VALUES (?, ?, ?)"
    }
}

fn unix_millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

fn store_error(operation: &'static str, error: sqlx::Error) -> SessionStoreError {
    SessionStoreError::new(format!("SQLx session store {operation} failed: {error}"))
}

impl<DB> SessionStore for SqlxSessionStore<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> &'q str: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    fn load<'a>(&'a self, id: &'a str) -> StoreFuture<'a, Option<SessionRecord>> {
        let id = id.to_owned();
        let pool = self.database.pool().clone();
        let clock = Arc::clone(&self.clock);
        Box::pin(async move {
            let row = sqlx::query::<DB>(load_sql::<DB>())
                .bind(id.as_str())
                .fetch_optional(&pool)
                .await
                .map_err(|error| store_error("load", error))?;
            let Some(row) = row else {
                return Ok(None);
            };
            let data: String = row.try_get(0).map_err(|error| store_error("load", error))?;
            let expires_at: i64 = row.try_get(1).map_err(|error| store_error("load", error))?;
            if expires_at <= unix_millis(clock.now()) {
                return Ok(None);
            }
            let data = serde_json::from_str(&data).map_err(|error| {
                SessionStoreError::new(format!("SQLx session data is not valid JSON: {error}"))
            })?;
            Ok(Some(SessionRecord {
                data,
                expires_at: time_from_millis(expires_at),
            }))
        })
    }

    fn save<'a>(&'a self, id: &'a str, record: SessionRecord) -> StoreFuture<'a, ()> {
        let id = id.to_owned();
        let pool = self.database.pool().clone();
        Box::pin(async move {
            let data = serde_json::to_string(&record.data).map_err(|error| {
                SessionStoreError::new(format!("failed to encode SQLx session data: {error}"))
            })?;
            let expires_at = unix_millis(record.expires_at);
            let mut transaction = pool
                .begin()
                .await
                .map_err(|error| store_error("save", error))?;
            sqlx::query::<DB>(delete_sql::<DB>())
                .bind(id.as_str())
                .execute(&mut *transaction)
                .await
                .map_err(|error| store_error("save", error))?;
            sqlx::query::<DB>(insert_sql::<DB>())
                .bind(id.as_str())
                .bind(data.as_str())
                .bind(expires_at)
                .execute(&mut *transaction)
                .await
                .map_err(|error| store_error("save", error))?;
            transaction
                .commit()
                .await
                .map_err(|error| store_error("save", error))?;
            Ok(())
        })
    }

    fn delete<'a>(&'a self, id: &'a str) -> StoreFuture<'a, ()> {
        let id = id.to_owned();
        let pool = self.database.pool().clone();
        Box::pin(async move {
            sqlx::query::<DB>(delete_sql::<DB>())
                .bind(id.as_str())
                .execute(&pool)
                .await
                .map_err(|error| store_error("delete", error))?;
            Ok(())
        })
    }
}

fn time_from_millis(millis: i64) -> SystemTime {
    if millis <= 0 {
        UNIX_EPOCH
    } else {
        UNIX_EPOCH + std::time::Duration::from_millis(millis as u64)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use keldstone::sessions::SessionRecord;
    use keldstone_clock::{Clock, ManualClock};
    use serde_json::json;
    use sqlx::sqlite::SqlitePoolOptions;

    fn data(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        serde_json::from_value(value).unwrap()
    }

    #[tokio::test]
    async fn sqlite_store_round_trips_updates_and_deletes_transactionally() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(CREATE_SESSIONS_TABLE_SQL)
            .execute(&pool)
            .await
            .unwrap();
        let store = SqlxSessionStore::from_pool(pool.clone());

        let expires = SystemTime::now() + std::time::Duration::from_secs(60);
        store
            .save(
                "session-a",
                SessionRecord {
                    data: data(json!({"user": "alice"})),
                    expires_at: expires,
                },
            )
            .await
            .unwrap();
        let loaded = store.load("session-a").await.unwrap().unwrap();
        assert_eq!(loaded.data, data(json!({"user": "alice"})));
        assert!(loaded.expires_at >= SystemTime::now());

        store
            .save(
                "session-a",
                SessionRecord {
                    data: data(json!({"user": "bob", "role": "admin"})),
                    expires_at: expires,
                },
            )
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_sessions")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(
            store.load("session-a").await.unwrap().unwrap().data,
            data(json!({"user": "bob", "role": "admin"}))
        );

        store
            .save(
                "expired",
                SessionRecord {
                    data: data(json!({"user": "old"})),
                    expires_at: SystemTime::now() - std::time::Duration::from_secs(60),
                },
            )
            .await
            .unwrap();
        assert!(store.load("expired").await.unwrap().is_none());
        store.purge_expired().await.unwrap();
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_sessions")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(remaining, 1);

        store.delete("session-a").await.unwrap();
        assert!(store.load("session-a").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn sqlite_store_uses_the_injected_clock() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(CREATE_SESSIONS_TABLE_SQL)
            .execute(&pool)
            .await
            .unwrap();
        let manual = Arc::new(ManualClock::new(
            UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        ));
        let clock: Arc<dyn Clock> = manual.clone();
        let store = SqlxSessionStore::from_pool(pool).with_clock(clock);
        let expires = UNIX_EPOCH + Duration::from_secs(1_700_000_060);
        store
            .save(
                "clocked",
                SessionRecord {
                    data: data(json!({"user": "alice"})),
                    expires_at: expires,
                },
            )
            .await
            .unwrap();
        assert!(store.load("clocked").await.unwrap().is_some());
        manual.advance(Duration::from_secs(61));
        assert!(store.load("clocked").await.unwrap().is_none());
    }
}
