//! SQLx-backed idempotency storage for the core `Idempotency` middleware.
//!
//! Enable the `idempotency` feature to use [`SqlxIdempotencyStore`]. The store
//! keeps all state in the fixed `keldstone_idempotency` table and works with
//! SQLite, PostgreSQL, and MySQL through the application's SQLx driver. Keys
//! are SHA-256 hashed before storage, so the table has a bounded primary key
//! and the store accepts keys of any length. Fingerprints, timestamps, and
//! serialized responses are always bound parameters.
//!
//! # Table
//!
//! Use [`setup_idempotency`] or create the table in an application migration
//! with [`CREATE_IDEMPOTENCY_TABLE_SQL`]. MySQL should use
//! [`CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL`] (or the setup helper), because the
//! MySQL `TEXT` type cannot hold the default 1 MiB replayable response:
//!
//! ```sql
//! CREATE TABLE IF NOT EXISTS keldstone_idempotency (
//!   key_hash VARCHAR(64) PRIMARY KEY NOT NULL,
//!   fingerprint TEXT NOT NULL,
//!   state VARCHAR(16) NOT NULL,
//!   response TEXT NOT NULL,
//!   expires_at BIGINT NOT NULL
//! );
//! ```
//!
//! The table is intentionally fixed. Expired rows are reclaimed by the next
//! `begin` for the same key; [`SqlxIdempotencyStore::purge_expired`] removes
//! expired rows in bulk and can be called from application maintenance.
//!
//! # Setup and usage
//!
//! ```ignore
//! use std::sync::Arc;
//!
//! use keldstone::{App, Idempotency, IdempotencyConfig};
//! use keldstone_sqlx::{SqlxIdempotencyStore, setup_idempotency};
//!
//! setup_idempotency(&pool).await?;
//! let store = Arc::new(SqlxIdempotencyStore::from_pool(pool.clone()));
//! let app = App::new(state).layer(
//!     Idempotency::new(IdempotencyConfig::new()).with_store(store),
//! );
//! ```
//!
//! # Concurrency and isolation
//!
//! State changes use short autocommit statements instead of a multi-statement
//! read/write transaction. A new claim relies on the primary key so exactly one
//! `INSERT` wins. An expired row is removed with a conditional
//! `DELETE ... WHERE expires_at <= now`, and the next `INSERT` still has to win
//! the primary key. Completion runs a conditional `UPDATE ... WHERE fingerprint
//! = ... AND state = 'pending' AND expires_at > now` and reads back a unique
//! per-completion nonce to prove which caller's update is stored. Abort is a
//! conditional delete. No dialect-specific upsert or affected-row API is used.
//!
//! Conditional writes are evaluated against the current row while holding its
//! lock: PostgreSQL READ COMMITTED and MySQL's current-read default re-evaluate
//! the predicate after waiting for a concurrent writer, and SQLite serializes
//! writers. No read snapshot is held open across the check.
//!
//! The store therefore assumes ordinary read-committed semantics (or MySQL's
//! current-read default), a shared database for all application instances, and
//! reasonably synchronized wall clocks. PostgreSQL REPEATABLE READ or
//! SERIALIZABLE may surface a serialization failure instead of updating under
//! a concurrent reclaim; that is a safe store error, not a double claim. The
//! store does not coordinate across databases, and it does not retry arbitrary
//! database failures; those surface as store errors and the middleware returns
//! a safe 503 response.
//!
//! # Data handling
//!
//! Only the SHA-256 key hash, request fingerprint, state, serialized response,
//! and expiry are stored. The serialized response contains the response status,
//! headers, and base64-encoded body, and is not encrypted by this store. Store
//! errors are static messages and never include keys, fingerprints, response
//! bytes, or SQL details. Times are Unix epoch milliseconds and `Duration` TTLs
//! are clamped to at least one millisecond; like the core memory and Redis
//! stores, the store uses the injected clock (system time by default).

use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use keldstone::{IdempotencyClaim, IdempotencyResponse, IdempotencyStore, IdempotencyStoreError};
use keldstone_clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Database as SqlxDatabase, Pool, Row};
use uuid::Uuid;

use crate::Database;

/// The fixed idempotency table name.
pub const IDEMPOTENCY_TABLE: &str = "keldstone_idempotency";

/// The table schema expected by [`SqlxIdempotencyStore`] on SQLite and
/// PostgreSQL.
///
/// Applications own migrations and should create this table before serving
/// idempotent requests. MySQL should use [`CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL`]
/// instead so the response column is `LONGTEXT` rather than the 64 KiB `TEXT`
/// type.
pub const CREATE_IDEMPOTENCY_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS keldstone_idempotency (\
key_hash VARCHAR(64) PRIMARY KEY NOT NULL, \
fingerprint TEXT NOT NULL, \
state VARCHAR(16) NOT NULL, \
response TEXT NOT NULL, \
expires_at BIGINT NOT NULL)";

/// The MySQL table schema expected by [`SqlxIdempotencyStore`].
///
/// This differs from [`CREATE_IDEMPOTENCY_TABLE_SQL`] only in using `LONGTEXT`
/// for the serialized response so responses larger than the MySQL `TEXT` limit
/// can be replayed. [`setup_idempotency`] selects this DDL automatically.
pub const CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL: &str = "CREATE TABLE IF NOT EXISTS keldstone_idempotency (\
key_hash VARCHAR(64) PRIMARY KEY NOT NULL, \
fingerprint TEXT NOT NULL, \
state VARCHAR(16) NOT NULL, \
response LONGTEXT NOT NULL, \
expires_at BIGINT NOT NULL)";

/// Fixed idempotency schema statements for SQLite and PostgreSQL.
pub const IDEMPOTENCY_SCHEMA_SQL: &[&str] = &[CREATE_IDEMPOTENCY_TABLE_SQL];

/// Fixed idempotency schema statements for MySQL.
pub const IDEMPOTENCY_SCHEMA_MYSQL_SQL: &[&str] = &[CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL];

const BEGIN_ATTEMPTS: usize = 16;
const PENDING_STATE: &str = "pending";
const COMPLETE_STATE: &str = "complete";

/// A SQLx-backed [`IdempotencyStore`] using the fixed `keldstone_idempotency`
/// table.
///
/// The store is cloneable and wraps an application-owned [`Database`] or SQLx
/// pool. It stores the SHA-256 hash of the key rather than the raw key. See the
/// crate documentation for the idempotency schema, concurrency model, and
/// limits.
pub struct SqlxIdempotencyStore<DB>
where
    DB: SqlxDatabase,
{
    database: Database<DB>,
    clock: Arc<dyn Clock>,
}

impl<DB> Clone for SqlxIdempotencyStore<DB>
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

impl<DB> std::fmt::Debug for SqlxIdempotencyStore<DB>
where
    DB: SqlxDatabase,
{
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SqlxIdempotencyStore")
            .field("database", &self.database)
            .finish()
    }
}

impl<DB> SqlxIdempotencyStore<DB>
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

    /// Use an injected clock for claim, completion, abort, and cleanup expiry.
    ///
    /// Pass the same clock to [`Idempotency::with_clock`](keldstone::Idempotency::with_clock)
    /// so middleware expiry windows and this store agree on the current time.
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

impl<DB> SqlxIdempotencyStore<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
{
    /// Delete every idempotency row whose expiry has passed.
    ///
    /// Expired rows are already reclaimed by `begin`, but periodic deletion
    /// keeps the table and its expiry index small.
    pub async fn purge_expired(&self) -> Result<(), IdempotencyStoreError> {
        let pool = self.database.pool().clone();
        let now = unix_millis(self.clock.now());
        sqlx::query::<DB>(delete_expired_sql::<DB>())
            .bind(now)
            .execute(&pool)
            .await
            .map_err(|_| store_error("purge"))?;
        Ok(())
    }
}

async fn claim_begin<DB>(
    pool: Pool<DB>,
    key_hash: String,
    fingerprint: String,
    lease_millis: i64,
    now: i64,
) -> Result<IdempotencyClaim, IdempotencyStoreError>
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
    let pending_expires_at = now.saturating_add(lease_millis);

    for _ in 0..BEGIN_ATTEMPTS {
        let row = sqlx::query::<DB>(select_sql::<DB>())
            .bind(key_hash.as_str())
            .fetch_optional(&pool)
            .await
            .map_err(|_| store_error("begin"))?;

        let Some(row) = row else {
            match sqlx::query::<DB>(insert_sql::<DB>())
                .bind(key_hash.as_str())
                .bind(fingerprint.as_str())
                .bind(pending_expires_at)
                .execute(&pool)
                .await
            {
                Ok(_) => return Ok(IdempotencyClaim::Acquired),
                Err(error) if is_unique_violation(&error) => continue,
                Err(_) => return Err(store_error("begin")),
            }
        };

        let entry = entry_from_row::<DB>(&row)?;
        if entry.expires_at <= now {
            // Deleting the expired row is a compare-and-swap of its own. If a
            // concurrent claimant already reclaimed it, the delete affects no
            // rows and the next insert still has to win the primary key.
            sqlx::query::<DB>(delete_expired_key_sql::<DB>())
                .bind(key_hash.as_str())
                .bind(now)
                .execute(&pool)
                .await
                .map_err(|_| store_error("begin"))?;
            continue;
        }

        if entry.fingerprint != fingerprint {
            return Ok(IdempotencyClaim::Mismatch);
        }
        match entry.state.as_str() {
            PENDING_STATE => {
                let remaining = entry.expires_at.saturating_sub(now).max(1);
                return Ok(IdempotencyClaim::InProgress {
                    retry_after: Duration::from_millis(u64::try_from(remaining).unwrap_or(1)),
                });
            }
            COMPLETE_STATE => {
                return Ok(IdempotencyClaim::Completed(StoredResponse::decode(
                    &entry.response,
                )?));
            }
            _ => {
                return Err(IdempotencyStoreError::new(
                    "idempotency row has an invalid state",
                ));
            }
        }
    }

    Err(IdempotencyStoreError::new("idempotency claim contention"))
}

async fn claim_complete<DB>(
    pool: Pool<DB>,
    key_hash: String,
    fingerprint: String,
    response: IdempotencyResponse,
    ttl_millis: i64,
    now: i64,
) -> Result<(), IdempotencyStoreError>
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
    let response = StoredResponse::encode(&response)?;
    let expires_at = now.saturating_add(ttl_millis);
    sqlx::query::<DB>(complete_sql::<DB>())
        .bind(response.as_str())
        .bind(expires_at)
        .bind(key_hash.as_str())
        .bind(fingerprint.as_str())
        .bind(now)
        .execute(&pool)
        .await
        .map_err(|_| store_error("complete"))?;

    // A conditional update cannot report its affected-row count generically
    // across SQLx drivers. The serialized response contains a unique nonce, so
    // reading it back proves whether this call won the pending-to-complete
    // transition; a concurrent completion stores a different nonce.
    let row = sqlx::query::<DB>(select_sql::<DB>())
        .bind(key_hash.as_str())
        .fetch_optional(&pool)
        .await
        .map_err(|_| store_error("complete"))?;
    let Some(row) = row else {
        return Err(IdempotencyStoreError::new(
            "idempotency claim is no longer pending",
        ));
    };
    let entry = entry_from_row::<DB>(&row)?;
    if entry.state != COMPLETE_STATE || entry.response != response {
        return Err(IdempotencyStoreError::new(
            "idempotency claim is no longer pending",
        ));
    }
    Ok(())
}

async fn claim_abort<DB>(
    pool: Pool<DB>,
    key_hash: String,
    fingerprint: String,
    now: i64,
) -> Result<(), IdempotencyStoreError>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> &'q str: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    sqlx::query::<DB>(abort_sql::<DB>())
        .bind(key_hash.as_str())
        .bind(fingerprint.as_str())
        .bind(now)
        .execute(&pool)
        .await
        .map_err(|_| store_error("abort"))?;
    Ok(())
}

impl<DB> IdempotencyStore for SqlxIdempotencyStore<DB>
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
    fn begin<'a>(
        &'a self,
        key: &'a str,
        fingerprint: &'a str,
        _ttl: Duration,
        in_progress_ttl: Duration,
    ) -> Pin<
        Box<
            dyn std::future::Future<Output = Result<IdempotencyClaim, IdempotencyStoreError>>
                + Send
                + 'a,
        >,
    > {
        let pool = self.database.pool().clone();
        let key_hash = key_hash(key);
        let fingerprint = fingerprint.to_owned();
        let lease_millis = duration_millis(in_progress_ttl);
        let now = unix_millis(self.clock.now());
        Box::pin(async move { claim_begin(pool, key_hash, fingerprint, lease_millis, now).await })
    }

    fn complete<'a>(
        &'a self,
        key: &'a str,
        fingerprint: &'a str,
        response: IdempotencyResponse,
        ttl: Duration,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<(), IdempotencyStoreError>> + Send + 'a>>
    {
        let pool = self.database.pool().clone();
        let key_hash = key_hash(key);
        let fingerprint = fingerprint.to_owned();
        let ttl_millis = duration_millis(ttl);
        let now = unix_millis(self.clock.now());
        Box::pin(async move {
            claim_complete(pool, key_hash, fingerprint, response, ttl_millis, now).await
        })
    }

    fn abort<'a>(
        &'a self,
        key: &'a str,
        fingerprint: &'a str,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<(), IdempotencyStoreError>> + Send + 'a>>
    {
        let pool = self.database.pool().clone();
        let key_hash = key_hash(key);
        let fingerprint = fingerprint.to_owned();
        let now = unix_millis(self.clock.now());
        Box::pin(async move { claim_abort(pool, key_hash, fingerprint, now).await })
    }
}

/// Create the fixed idempotency table for any supported SQLx database.
///
/// The setup helper selects the MySQL `LONGTEXT` response column
/// automatically. Applications that manage schema in SQLx migrations can use
/// [`CREATE_IDEMPOTENCY_TABLE_SQL`] or
/// [`CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL`] directly.
pub async fn setup_idempotency<DB>(pool: &Pool<DB>) -> Result<(), IdempotencyStoreError>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    sqlx::query::<DB>(setup_sql::<DB>())
        .execute(pool)
        .await
        .map_err(|_| IdempotencyStoreError::new("SQLx idempotency schema setup failed"))?;
    Ok(())
}

/// Create the idempotency table on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_idempotency_sqlite(
    pool: &sqlx::SqlitePool,
) -> Result<(), IdempotencyStoreError> {
    setup_idempotency(pool).await
}

/// Create the idempotency table on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_idempotency_postgres(pool: &sqlx::PgPool) -> Result<(), IdempotencyStoreError> {
    setup_idempotency(pool).await
}

/// Create the idempotency table on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_idempotency_mysql(pool: &sqlx::MySqlPool) -> Result<(), IdempotencyStoreError> {
    setup_idempotency(pool).await
}

fn setup_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "MySQL" {
        CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL
    } else {
        CREATE_IDEMPOTENCY_TABLE_SQL
    }
}

fn select_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "PostgreSQL" {
        "SELECT fingerprint, state, response, expires_at \
         FROM keldstone_idempotency WHERE key_hash = $1"
    } else {
        "SELECT fingerprint, state, response, expires_at \
         FROM keldstone_idempotency WHERE key_hash = ?"
    }
}

fn insert_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "PostgreSQL" {
        "INSERT INTO keldstone_idempotency \
         (key_hash, fingerprint, state, response, expires_at) \
         VALUES ($1, $2, 'pending', '', $3)"
    } else {
        "INSERT INTO keldstone_idempotency \
         (key_hash, fingerprint, state, response, expires_at) \
         VALUES (?, ?, 'pending', '', ?)"
    }
}

fn delete_expired_key_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "PostgreSQL" {
        "DELETE FROM keldstone_idempotency WHERE key_hash = $1 AND expires_at <= $2"
    } else {
        "DELETE FROM keldstone_idempotency WHERE key_hash = ? AND expires_at <= ?"
    }
}

fn complete_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "PostgreSQL" {
        "UPDATE keldstone_idempotency SET state = 'complete', response = $1, expires_at = $2 \
         WHERE key_hash = $3 AND fingerprint = $4 AND state = 'pending' AND expires_at > $5"
    } else {
        "UPDATE keldstone_idempotency SET state = 'complete', response = ?, expires_at = ? \
         WHERE key_hash = ? AND fingerprint = ? AND state = 'pending' AND expires_at > ?"
    }
}

fn abort_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "PostgreSQL" {
        "DELETE FROM keldstone_idempotency \
         WHERE key_hash = $1 AND fingerprint = $2 AND state = 'pending' AND expires_at > $3"
    } else {
        "DELETE FROM keldstone_idempotency \
         WHERE key_hash = ? AND fingerprint = ? AND state = 'pending' AND expires_at > ?"
    }
}

fn delete_expired_sql<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "PostgreSQL" {
        "DELETE FROM keldstone_idempotency WHERE expires_at <= $1"
    } else {
        "DELETE FROM keldstone_idempotency WHERE expires_at <= ?"
    }
}

fn key_hash(key: &str) -> String {
    hex(&Sha256::digest(key.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

fn duration_millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis())
        .unwrap_or(i64::MAX)
        .max(1)
}

fn unix_millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

fn store_error(operation: &'static str) -> IdempotencyStoreError {
    IdempotencyStoreError::new(format!("SQLx idempotency store {operation} failed"))
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|database| database.is_unique_violation())
}

struct StoredRow {
    fingerprint: String,
    state: String,
    response: String,
    expires_at: i64,
}

fn entry_from_row<DB>(row: &DB::Row) -> Result<StoredRow, IdempotencyStoreError>
where
    DB: SqlxDatabase,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    Ok(StoredRow {
        fingerprint: row.try_get(0).map_err(|_| store_error("read"))?,
        state: row.try_get(1).map_err(|_| store_error("read"))?,
        response: row.try_get(2).map_err(|_| store_error("read"))?,
        expires_at: row.try_get(3).map_err(|_| store_error("read"))?,
    })
}

#[derive(Serialize, Deserialize)]
struct StoredResponse {
    #[serde(default)]
    nonce: String,
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl StoredResponse {
    fn encode(response: &IdempotencyResponse) -> Result<String, IdempotencyStoreError> {
        let stored = Self {
            nonce: Uuid::new_v4().to_string(),
            status: response.status.as_u16(),
            headers: response
                .headers
                .iter()
                .map(|(name, value)| (name.as_str().to_owned(), STANDARD.encode(value.as_bytes())))
                .collect(),
            body: STANDARD.encode(response.body.as_ref()),
        };
        serde_json::to_string(&stored)
            .map_err(|_| IdempotencyStoreError::new("idempotency response could not be encoded"))
    }

    fn decode(response: &str) -> Result<IdempotencyResponse, IdempotencyStoreError> {
        let stored: Self = serde_json::from_str(response)
            .map_err(|_| IdempotencyStoreError::new("stored idempotency response is invalid"))?;
        let status = StatusCode::from_u16(stored.status)
            .map_err(|_| IdempotencyStoreError::new("stored idempotency response is invalid"))?;
        let mut headers = HeaderMap::new();
        for (name, value) in stored.headers {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                IdempotencyStoreError::new("stored idempotency response is invalid")
            })?;
            let value = STANDARD.decode(value.as_bytes()).map_err(|_| {
                IdempotencyStoreError::new("stored idempotency response is invalid")
            })?;
            let value = HeaderValue::from_bytes(&value).map_err(|_| {
                IdempotencyStoreError::new("stored idempotency response is invalid")
            })?;
            headers.append(name, value);
        }
        let body = STANDARD
            .decode(stored.body.as_bytes())
            .map_err(|_| IdempotencyStoreError::new("stored idempotency response is invalid"))?;
        Ok(IdempotencyResponse {
            status,
            headers,
            body: body.into(),
        })
    }
}
