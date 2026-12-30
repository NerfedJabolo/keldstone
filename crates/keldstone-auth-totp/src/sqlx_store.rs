//! Fixed-schema SQLx storage for TOTP enrollments.
//!
//! The generic [`SqlxTotpStore`] and setup helpers work with SQLite,
//! PostgreSQL, and MySQL through the SQLx 0.9 family. Only the encrypted
//! secret, its nonce, the optional key identifier, TOTP parameters, lifecycle
//! state, replay counter, recovery-code digests, timestamps, and revision are
//! persisted. Setup and migration helpers add the key identifier column to
//! tables created by Keldstone 1.0 without rewriting existing rows.

use crate::cipher::{EncryptedSecret, NONCE_LEN};
use crate::error::{TotpError, TotpResult};
use crate::keyring::TotpKeyId;
use crate::store::{TotpRecord, TotpStatus, TotpStore, TotpStoreFuture};
use crate::totp::{TotpAlgorithm, TotpParameters};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sqlx::{Database as SqlxDatabase, Pool, Row};

/// Row-count access for SQLx query results.
///
/// SQLx 0.9 exposes `rows_affected` only on each driver's concrete
/// `QueryResult`, so the generic store uses this helper trait as a bound. It is
/// implemented for SQLite, PostgreSQL, and MySQL query results as their driver
/// features are enabled; applications using those databases do not need to
/// implement or name it.
pub trait SqlxRowsAffected {
    /// Number of rows affected by the statement.
    fn affected(&self) -> u64;
}

#[cfg(feature = "sqlite")]
impl SqlxRowsAffected for sqlx::sqlite::SqliteQueryResult {
    fn affected(&self) -> u64 {
        self.rows_affected()
    }
}

#[cfg(feature = "postgres")]
impl SqlxRowsAffected for sqlx::postgres::PgQueryResult {
    fn affected(&self) -> u64 {
        self.rows_affected()
    }
}

#[cfg(feature = "mysql")]
impl SqlxRowsAffected for sqlx::mysql::MySqlQueryResult {
    fn affected(&self) -> u64 {
        self.rows_affected()
    }
}

const TOTP_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_auth_totp (\
user_id VARCHAR(255) PRIMARY KEY NOT NULL, \
secret_ciphertext TEXT NOT NULL, \
secret_nonce VARCHAR(32) NOT NULL, \
key_id VARCHAR(64), \
step_seconds BIGINT NOT NULL, \
code_digits BIGINT NOT NULL, \
hash_algorithm VARCHAR(16) NOT NULL, \
enrollment_status VARCHAR(16) NOT NULL, \
last_used_counter BIGINT, \
recovery_code_hashes TEXT NOT NULL, \
created_at BIGINT NOT NULL, \
confirmed_at BIGINT, \
revision BIGINT NOT NULL)";

const TOTP_KEY_ID_MIGRATION: &str = "ALTER TABLE keldstone_auth_totp ADD COLUMN key_id VARCHAR(64)";

/// Fixed TOTP table DDL.
///
/// The schema includes the nullable `key_id` column added for Keldstone 1.0
/// upgrades. Legacy tables are upgraded additively by [`setup_totp`] or
/// [`migrate_totp`].
pub const TOTP_SCHEMA_SQL: &[&str] = &[TOTP_DDL];

/// Create the fixed TOTP table for any supported SQLx database.
///
/// The table stores encrypted secrets and recovery-code digests only. It is
/// safe to call repeatedly; existing rows are never modified. Calling this on
/// a table created by Keldstone 1.0 adds the nullable `key_id` column without
/// rewriting rows, leaving legacy records unversioned.
pub async fn setup_totp<DB>(pool: &Pool<DB>) -> TotpResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    for ddl in TOTP_SCHEMA_SQL {
        sqlx::query(*ddl).execute(pool).await.map_err(store_error)?;
    }
    migrate_totp(pool).await
}

/// Add the nullable `key_id` column to an existing TOTP table.
///
/// This is the additive migration for tables created by Keldstone 1.0. Existing
/// rows keep `key_id = NULL` and remain decryptable with a configured legacy
/// key or after an explicit rewrap. The helper is idempotent: an existing
/// column is accepted. It does not create the table; call [`setup_totp`] on a
/// new database.
pub async fn migrate_totp<DB>(pool: &Pool<DB>) -> TotpResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    match sqlx::query(TOTP_KEY_ID_MIGRATION).execute(pool).await {
        Ok(_) => Ok(()),
        Err(error) if is_duplicate_column_error(&error) => Ok(()),
        Err(error) => Err(store_error(error)),
    }
}

/// Create the TOTP table on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_totp_sqlite(pool: &sqlx::SqlitePool) -> TotpResult<()> {
    setup_totp(pool).await
}

/// Create the TOTP table on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_totp_postgres(pool: &sqlx::PgPool) -> TotpResult<()> {
    setup_totp(pool).await
}

/// Create the TOTP table on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_totp_mysql(pool: &sqlx::MySqlPool) -> TotpResult<()> {
    setup_totp(pool).await
}

/// Add the nullable `key_id` column to an existing TOTP table on SQLite.
#[cfg(feature = "sqlite")]
pub async fn migrate_totp_sqlite(pool: &sqlx::SqlitePool) -> TotpResult<()> {
    migrate_totp(pool).await
}

/// Add the nullable `key_id` column to an existing TOTP table on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn migrate_totp_postgres(pool: &sqlx::PgPool) -> TotpResult<()> {
    migrate_totp(pool).await
}

/// Add the nullable `key_id` column to an existing TOTP table on MySQL.
#[cfg(feature = "mysql")]
pub async fn migrate_totp_mysql(pool: &sqlx::MySqlPool) -> TotpResult<()> {
    migrate_totp(pool).await
}

/// A fixed-schema SQLx implementation of [`TotpStore`].
///
/// `compare_and_swap` issues a single conditional `UPDATE` keyed by user id
/// and the expected revision, so replay prevention and recovery-code
/// consumption remain atomic across processes sharing the database.
pub struct SqlxTotpStore<DB: SqlxDatabase> {
    pool: Pool<DB>,
}

impl<DB: SqlxDatabase> Clone for SqlxTotpStore<DB> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB: SqlxDatabase> SqlxTotpStore<DB> {
    /// Create a store from an application-owned SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Alias for [`SqlxTotpStore::new`].
    pub fn from_pool(pool: Pool<DB>) -> Self {
        Self::new(pool)
    }

    /// Borrow the pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }
}

impl<DB> TotpStore for SqlxTotpStore<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<String>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<i64>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
    <DB as SqlxDatabase>::QueryResult: SqlxRowsAffected,
{
    fn insert<'a>(&'a self, record: TotpRecord) -> TotpStoreFuture<'a, bool> {
        Box::pin(async move {
            let encoded = EncodedRecord::from_record(&record)?;
            let sql = query::<DB>(
                "INSERT INTO keldstone_auth_totp \
                 (user_id, secret_ciphertext, secret_nonce, key_id, step_seconds, code_digits, \
                  hash_algorithm, enrollment_status, last_used_counter, recovery_code_hashes, \
                  created_at, confirmed_at, revision) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(encoded.user_id)
                .bind(encoded.secret_ciphertext)
                .bind(encoded.secret_nonce)
                .bind(encoded.key_id)
                .bind(encoded.step_seconds)
                .bind(encoded.code_digits)
                .bind(encoded.hash_algorithm)
                .bind(encoded.enrollment_status)
                .bind(encoded.last_used_counter)
                .bind(encoded.recovery_code_hashes)
                .bind(encoded.created_at)
                .bind(encoded.confirmed_at)
                .bind(encoded.revision)
                .execute(&self.pool)
                .await;
            match result {
                Ok(_) => Ok(true),
                Err(sqlx::Error::Database(error)) if error.is_unique_violation() => Ok(false),
                Err(_) => Err(TotpError::Store),
            }
        })
    }

    fn get<'a>(&'a self, user_id: &'a str) -> TotpStoreFuture<'a, Option<TotpRecord>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT user_id, secret_ciphertext, secret_nonce, step_seconds, code_digits, \
                 hash_algorithm, enrollment_status, last_used_counter, recovery_code_hashes, \
                 created_at, confirmed_at, revision, key_id FROM keldstone_auth_totp \
                 WHERE user_id = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| record_from_row::<DB>(&row)).transpose()
        })
    }

    fn compare_and_swap<'a>(
        &'a self,
        record: TotpRecord,
        expected_revision: u64,
    ) -> TotpStoreFuture<'a, bool> {
        Box::pin(async move {
            let encoded = EncodedRecord::from_record(&record)?;
            let expected_revision = to_i64(expected_revision)?;
            let sql = query::<DB>(
                "UPDATE keldstone_auth_totp SET secret_ciphertext = ?, secret_nonce = ?, \
                 key_id = ?, step_seconds = ?, code_digits = ?, hash_algorithm = ?, \
                 enrollment_status = ?, last_used_counter = ?, recovery_code_hashes = ?, \
                 created_at = ?, confirmed_at = ?, revision = ? WHERE user_id = ? AND revision = ?",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(encoded.secret_ciphertext)
                .bind(encoded.secret_nonce)
                .bind(encoded.key_id)
                .bind(encoded.step_seconds)
                .bind(encoded.code_digits)
                .bind(encoded.hash_algorithm)
                .bind(encoded.enrollment_status)
                .bind(encoded.last_used_counter)
                .bind(encoded.recovery_code_hashes)
                .bind(encoded.created_at)
                .bind(encoded.confirmed_at)
                .bind(encoded.revision)
                .bind(encoded.user_id)
                .bind(expected_revision)
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(result.affected() == 1)
        })
    }

    fn delete<'a>(&'a self, user_id: &'a str) -> TotpStoreFuture<'a, bool> {
        Box::pin(async move {
            let result = sqlx::query::<DB>("DELETE FROM keldstone_auth_totp WHERE user_id = ?")
                .bind(user_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(result.affected() > 0)
        })
    }
}

struct EncodedRecord {
    user_id: String,
    secret_ciphertext: String,
    secret_nonce: String,
    key_id: Option<String>,
    step_seconds: i64,
    code_digits: i64,
    hash_algorithm: String,
    enrollment_status: String,
    last_used_counter: Option<i64>,
    recovery_code_hashes: String,
    created_at: i64,
    confirmed_at: Option<i64>,
    revision: i64,
}

impl EncodedRecord {
    fn from_record(record: &TotpRecord) -> TotpResult<Self> {
        Ok(Self {
            user_id: record.user_id.clone(),
            secret_ciphertext: URL_SAFE_NO_PAD.encode(&record.secret.ciphertext),
            secret_nonce: URL_SAFE_NO_PAD.encode(record.secret.nonce),
            key_id: record
                .secret
                .key_id()
                .map(|key_id| key_id.as_str().to_owned()),
            step_seconds: to_i64(record.parameters.period)?,
            code_digits: i64::from(record.parameters.digits),
            hash_algorithm: record.parameters.algorithm.as_str().to_owned(),
            enrollment_status: status_to_str(record.status).to_owned(),
            last_used_counter: record.last_used_counter.map(to_i64).transpose()?,
            recovery_code_hashes: record.recovery_code_hashes.join("\n"),
            created_at: to_i64(record.created_at)?,
            confirmed_at: record.confirmed_at.map(to_i64).transpose()?,
            revision: to_i64(record.revision)?,
        })
    }
}

fn record_from_row<DB>(row: &<DB as SqlxDatabase>::Row) -> TotpResult<TotpRecord>
where
    DB: SqlxDatabase,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let user_id: String = row.try_get(0).map_err(store_error)?;
    let ciphertext_text: String = row.try_get(1).map_err(store_error)?;
    let nonce_text: String = row.try_get(2).map_err(store_error)?;
    let step_seconds: i64 = row.try_get(3).map_err(store_error)?;
    let code_digits: i64 = row.try_get(4).map_err(store_error)?;
    let hash_algorithm: String = row.try_get(5).map_err(store_error)?;
    let enrollment_status: String = row.try_get(6).map_err(store_error)?;
    let last_used_counter: Option<i64> = row.try_get(7).map_err(store_error)?;
    let recovery_code_hashes: String = row.try_get(8).map_err(store_error)?;
    let created_at: i64 = row.try_get(9).map_err(store_error)?;
    let confirmed_at: Option<i64> = row.try_get(10).map_err(store_error)?;
    let revision: i64 = row.try_get(11).map_err(store_error)?;
    let key_id_text: Option<String> = row.try_get(12).map_err(store_error)?;
    let stored_key_id = key_id_text
        .map(TotpKeyId::new)
        .transpose()
        .map_err(|_| TotpError::Store)?;

    let ciphertext = URL_SAFE_NO_PAD
        .decode(ciphertext_text.as_bytes())
        .map_err(|_| TotpError::Store)?;
    let nonce_bytes = URL_SAFE_NO_PAD
        .decode(nonce_text.as_bytes())
        .map_err(|_| TotpError::Store)?;
    let nonce: [u8; NONCE_LEN] = nonce_bytes.try_into().map_err(|_| TotpError::Store)?;
    let secret = EncryptedSecret::new(ciphertext, nonce);
    if secret.key_id() != stored_key_id {
        return Err(TotpError::Store);
    }

    Ok(TotpRecord {
        user_id,
        secret,
        parameters: TotpParameters {
            period: from_i64(step_seconds)?,
            digits: u32::try_from(code_digits).map_err(|_| TotpError::Store)?,
            algorithm: algorithm_from_str(&hash_algorithm)?,
        },
        status: status_from_str(&enrollment_status)?,
        last_used_counter: last_used_counter.map(from_i64).transpose()?,
        recovery_code_hashes: recovery_hashes_from_text(&recovery_code_hashes),
        created_at: from_i64(created_at)?,
        confirmed_at: confirmed_at.map(from_i64).transpose()?,
        revision: from_i64(revision)?,
    })
}

fn recovery_hashes_from_text(text: &str) -> Vec<String> {
    text.split('\n')
        .filter(|hash| !hash.is_empty())
        .map(str::to_owned)
        .collect()
}

fn algorithm_from_str(value: &str) -> TotpResult<TotpAlgorithm> {
    match value {
        "SHA1" => Ok(TotpAlgorithm::Sha1),
        "SHA256" => Ok(TotpAlgorithm::Sha256),
        "SHA512" => Ok(TotpAlgorithm::Sha512),
        _ => Err(TotpError::Store),
    }
}

fn status_to_str(status: TotpStatus) -> &'static str {
    match status {
        TotpStatus::Pending => "pending",
        TotpStatus::Active => "active",
    }
}

fn status_from_str(value: &str) -> TotpResult<TotpStatus> {
    match value {
        "pending" => Ok(TotpStatus::Pending),
        "active" => Ok(TotpStatus::Active),
        _ => Err(TotpError::Store),
    }
}

fn to_i64(value: u64) -> TotpResult<i64> {
    i64::try_from(value).map_err(|_| TotpError::Store)
}

fn from_i64(value: i64) -> TotpResult<u64> {
    u64::try_from(value).map_err(|_| TotpError::Store)
}

/// Render `?` placeholders as `$1`, `$2`, ... for PostgreSQL.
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

fn store_error(_error: sqlx::Error) -> TotpError {
    TotpError::Store
}

fn is_duplicate_column_error(error: &sqlx::Error) -> bool {
    let Some(database_error) = error.as_database_error() else {
        return false;
    };
    if matches!(database_error.code().as_deref(), Some("42701" | "1060")) {
        return true;
    }
    let message = database_error.message().to_ascii_lowercase();
    message.contains("duplicate column") || message.contains("already exists")
}

#[cfg(feature = "sqlite")]
const _: () = {
    fn assert_totp_store<T: TotpStore>() {}
    let _ = assert_totp_store::<SqlxTotpStore<sqlx::Sqlite>>;
};

#[cfg(feature = "postgres")]
const _: () = {
    fn assert_totp_store<T: TotpStore>() {}
    let _ = assert_totp_store::<SqlxTotpStore<sqlx::Postgres>>;
};

#[cfg(feature = "mysql")]
const _: () = {
    fn assert_totp_store<T: TotpStore>() {}
    let _ = assert_totp_store::<SqlxTotpStore<sqlx::MySql>>;
};

#[cfg(test)]
mod schema_tests {
    use super::*;

    #[test]
    fn ddl_persists_key_ids_and_migration_only_adds_a_nullable_column() {
        assert!(TOTP_DDL.contains("key_id VARCHAR(64)"));
        assert!(TOTP_KEY_ID_MIGRATION.contains("ADD COLUMN key_id VARCHAR(64)"));
        assert!(!TOTP_KEY_ID_MIGRATION.contains("NOT NULL"));
        assert!(!TOTP_KEY_ID_MIGRATION.contains("UPDATE"));
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use crate::service::{TotpConfig, TotpService};
    use crate::{TotpCipher, TotpError, TotpKeyId, TotpKeyRing, TotpStore, base32_decode, totp};
    use base64::Engine;
    use keldstone_clock::{Clock, ManualClock};
    use sqlx::Row;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    const KEY: [u8; 32] = [7; 32];
    const START: u64 = 1_234_567_890;
    const LEGACY_TOTP_DDL: &str = "CREATE TABLE keldstone_auth_totp (\
user_id VARCHAR(255) PRIMARY KEY NOT NULL, \
secret_ciphertext TEXT NOT NULL, \
secret_nonce VARCHAR(32) NOT NULL, \
step_seconds BIGINT NOT NULL, \
code_digits BIGINT NOT NULL, \
hash_algorithm VARCHAR(16) NOT NULL, \
enrollment_status VARCHAR(16) NOT NULL, \
last_used_counter BIGINT, \
recovery_code_hashes TEXT NOT NULL, \
created_at BIGINT NOT NULL, \
confirmed_at BIGINT, \
revision BIGINT NOT NULL)";

    fn record(user_id: &str, revision: u64) -> TotpRecord {
        TotpRecord {
            user_id: user_id.to_owned(),
            secret: EncryptedSecret::with_key_id(
                TotpKeyId::new("v1").expect("key id"),
                vec![1, 2, 3, 4],
                [5; NONCE_LEN],
            ),
            parameters: TotpParameters {
                period: 45,
                digits: 8,
                algorithm: TotpAlgorithm::Sha256,
            },
            status: TotpStatus::Pending,
            last_used_counter: Some(123),
            recovery_code_hashes: vec!["digest-one".to_owned(), "digest-two".to_owned()],
            created_at: 10,
            confirmed_at: None,
            revision,
        }
    }

    async fn setup() -> (sqlx::SqlitePool, SqlxTotpStore<sqlx::Sqlite>) {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("sqlite");
        setup_totp_sqlite(&pool).await.expect("setup");
        setup_totp_sqlite(&pool).await.expect("setup is idempotent");
        let store = SqlxTotpStore::new(pool.clone());
        (pool, store)
    }

    #[tokio::test]
    async fn sqlite_store_round_trips_insert_get_cas_and_delete() {
        let (_pool, store) = setup().await;
        let original = record("alice", 0);

        assert!(store.insert(original.clone()).await.expect("insert"));
        assert!(
            !store
                .insert(record("alice", 0))
                .await
                .expect("duplicate insert")
        );
        assert_eq!(
            store.get("alice").await.expect("get"),
            Some(original.clone())
        );
        assert_eq!(store.get("bob").await.expect("get"), None);

        let mut updated = record("alice", 1);
        updated.status = TotpStatus::Active;
        updated.confirmed_at = Some(20);
        updated.last_used_counter = Some(456);

        assert!(
            !store
                .compare_and_swap(updated.clone(), 99)
                .await
                .expect("stale revision")
        );
        assert_eq!(
            store.get("alice").await.expect("get"),
            Some(original.clone())
        );
        assert!(
            store
                .compare_and_swap(updated.clone(), 0)
                .await
                .expect("matching revision")
        );
        assert_eq!(
            store.get("alice").await.expect("get"),
            Some(updated.clone())
        );
        assert!(
            !store
                .compare_and_swap(record("alice", 2), 0)
                .await
                .expect("old revision after update")
        );
        assert!(
            store
                .compare_and_swap(record("alice", 2), 1)
                .await
                .expect("second update")
        );

        assert!(store.delete("alice").await.expect("delete"));
        assert!(!store.delete("alice").await.expect("delete again"));
        assert_eq!(store.get("alice").await.expect("get"), None);
        assert!(
            !store
                .compare_and_swap(record("missing", 1), 0)
                .await
                .expect("missing record")
        );
    }

    #[tokio::test]
    async fn sqlite_store_round_trips_every_algorithm_and_empty_digest_list() {
        let (_pool, store) = setup().await;
        for (index, algorithm) in [
            TotpAlgorithm::Sha1,
            TotpAlgorithm::Sha256,
            TotpAlgorithm::Sha512,
        ]
        .into_iter()
        .enumerate()
        {
            let mut stored = record(&format!("user-{index}"), 0);
            stored.parameters.algorithm = algorithm;
            stored.recovery_code_hashes.clear();
            stored.last_used_counter = None;
            stored.status = TotpStatus::Active;
            assert!(store.insert(stored.clone()).await.expect("insert"));
            assert_eq!(store.get(&stored.user_id).await.expect("get"), Some(stored));
        }
    }

    #[tokio::test]
    async fn sqlite_store_round_trips_versioned_and_legacy_key_ids() {
        let (_pool, store) = setup().await;
        let versioned = record("versioned", 0);
        let mut legacy = record("legacy", 0);
        legacy.secret = legacy.secret.without_key_id();

        assert!(store.insert(versioned.clone()).await.expect("insert"));
        assert!(store.insert(legacy.clone()).await.expect("insert"));
        assert_eq!(store.get("versioned").await.expect("get"), Some(versioned));
        assert_eq!(store.get("legacy").await.expect("get"), Some(legacy));
    }

    #[tokio::test]
    async fn sqlite_setup_and_migrate_add_key_id_without_rewriting_legacy_rows() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("sqlite");
        sqlx::query(LEGACY_TOTP_DDL)
            .execute(&pool)
            .await
            .expect("legacy table");

        let mut legacy = record("legacy-user", 3);
        legacy.secret = legacy.secret.without_key_id();
        let ciphertext = URL_SAFE_NO_PAD.encode(&legacy.secret.ciphertext);
        let nonce = URL_SAFE_NO_PAD.encode(legacy.secret.nonce);
        let hashes = legacy.recovery_code_hashes.join("\n");
        sqlx::query::<sqlx::Sqlite>(
            "INSERT INTO keldstone_auth_totp \
             (user_id, secret_ciphertext, secret_nonce, step_seconds, code_digits, \
              hash_algorithm, enrollment_status, last_used_counter, recovery_code_hashes, \
              created_at, confirmed_at, revision) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&legacy.user_id)
        .bind(&ciphertext)
        .bind(&nonce)
        .bind(45_i64)
        .bind(8_i64)
        .bind("SHA256")
        .bind("pending")
        .bind(Some(123_i64))
        .bind(&hashes)
        .bind(10_i64)
        .bind(None::<i64>)
        .bind(3_i64)
        .execute(&pool)
        .await
        .expect("legacy row");

        // setup_totp is the upgrade entry point and adds the column in place;
        // the explicit migration helper is idempotent afterwards.
        setup_totp_sqlite(&pool).await.expect("setup migrates");
        setup_totp_sqlite(&pool).await.expect("setup is idempotent");
        migrate_totp_sqlite(&pool)
            .await
            .expect("migrate is idempotent");

        let key_id: Option<String> =
            sqlx::query_scalar("SELECT key_id FROM keldstone_auth_totp WHERE user_id = ?")
                .bind("legacy-user")
                .fetch_one(&pool)
                .await
                .expect("key_id column");
        assert!(key_id.is_none());

        let store = SqlxTotpStore::new(pool);
        assert_eq!(
            store.get("legacy-user").await.expect("get"),
            Some(legacy),
            "existing row content and null key id are preserved"
        );
    }

    #[tokio::test]
    async fn sqlite_service_rotates_keys_and_rewraps_records() {
        let (_pool, store) = setup().await;
        let v1 = TotpKeyId::new("v1").expect("key id");
        let v2 = TotpKeyId::new("v2").expect("key id");
        let clock = Arc::new(ManualClock::new(UNIX_EPOCH + Duration::from_secs(START)));
        let clock_handle = clock.clone();
        let service = TotpService::with_key_ring(
            store.clone(),
            TotpKeyRing::new(v1.clone(), KEY),
            TotpConfig::new("Keldstone Tests").with_skew(1),
        )
        .with_clock(clock);

        let enrollment = service.enroll("alice").await.expect("enroll");
        let secret = base32_decode(&enrollment.secret).expect("secret");
        let parameters = TotpParameters::default();
        let confirmation = totp::totp(&secret, START, &parameters).expect("totp");
        service
            .confirm("alice", &confirmation)
            .await
            .expect("confirm");
        assert_eq!(
            store
                .get("alice")
                .await
                .expect("get")
                .expect("record")
                .secret
                .key_id(),
            Some(v1.clone())
        );

        service
            .rotate_encryption_key(v2.clone(), [8; 32])
            .expect("rotate");
        let outcome = service.rewrap_secret("alice").await.expect("rewrap");
        assert!(outcome.rewrapped);
        assert_eq!(outcome.previous_key_id, Some(v1.clone()));
        assert_eq!(outcome.key_id, v2.clone());
        assert_eq!(
            store
                .get("alice")
                .await
                .expect("get")
                .expect("record")
                .secret
                .key_id(),
            Some(v2.clone())
        );

        let next = totp::totp(&secret, START + 30, &parameters).expect("totp");
        service.verify("alice", &next).await.expect("verify");
        service.retire_encryption_key(&v1).expect("retire old key");
        assert_eq!(
            service.key_ring_metadata().keys,
            vec![
                crate::TotpKeyMetadata {
                    key_id: v1,
                    state: crate::TotpKeyState::Retired,
                },
                crate::TotpKeyMetadata {
                    key_id: v2,
                    state: crate::TotpKeyState::Active,
                },
            ]
        );
        clock_handle.advance(Duration::from_secs(30));
        let following = totp::totp(&secret, START + 60, &parameters).expect("totp");
        service
            .verify("alice", &following)
            .await
            .expect("verify after retirement");
    }

    #[tokio::test]
    async fn sqlite_service_stores_only_ciphertext_and_recovery_digests() {
        let (pool, store) = setup().await;
        let clock = Arc::new(ManualClock::new(UNIX_EPOCH + Duration::from_secs(START)));
        let clock: Arc<dyn Clock> = clock;
        let service = TotpService::new(
            store,
            TotpCipher::new(KEY),
            TotpConfig::new("Keldstone Tests"),
        )
        .with_clock(clock);
        let enrollment = service.enroll("alice").await.expect("enroll");

        let row = sqlx::query::<sqlx::Sqlite>(
            "SELECT secret_ciphertext, recovery_code_hashes FROM keldstone_auth_totp \
             WHERE user_id = ?",
        )
        .bind("alice")
        .fetch_one(&pool)
        .await
        .expect("raw row");
        let ciphertext: String = row.try_get(0).expect("ciphertext");
        let hashes: String = row.try_get(1).expect("hashes");

        let ciphertext = URL_SAFE_NO_PAD
            .decode(ciphertext.as_bytes())
            .expect("base64 ciphertext");
        let secret = base32_decode(&enrollment.secret).expect("base32 secret");
        assert!(
            !ciphertext
                .windows(secret.len())
                .any(|window| window == secret.as_slice())
        );
        let stored_hashes = recovery_hashes_from_text(&hashes);
        assert_eq!(stored_hashes.len(), enrollment.recovery_codes.len());
        for code in enrollment.recovery_codes.as_slice() {
            assert!(!hashes.contains(code.as_str()));
            let normalized = crate::recovery::normalize(code).expect("normalize");
            assert!(stored_hashes.contains(&crate::recovery::hash_normalized(&normalized)));
        }
    }

    #[tokio::test]
    async fn sqlite_store_works_with_totp_service() {
        let (_pool, store) = setup().await;
        let clock = Arc::new(ManualClock::new(UNIX_EPOCH + Duration::from_secs(START)));
        let clock: Arc<dyn Clock> = clock;
        let service = TotpService::new(
            store,
            TotpCipher::new(KEY),
            TotpConfig::new("Keldstone Tests").with_skew(1),
        )
        .with_clock(clock);

        let enrollment = service.enroll("alice").await.expect("enroll");
        let secret = base32_decode(&enrollment.secret).expect("secret");
        let parameters = TotpParameters::default();
        let confirmation = totp::totp(&secret, START, &parameters).expect("totp");
        service
            .confirm("alice", &confirmation)
            .await
            .expect("confirm");

        let next = totp::totp(&secret, START + 30, &parameters).expect("totp");
        service.verify("alice", &next).await.expect("verify");
        assert_eq!(
            service.verify("alice", &next).await,
            Err(TotpError::CodeReplayed)
        );

        let recovery_code = enrollment.recovery_codes[0].clone();
        service
            .recover("alice", &recovery_code)
            .await
            .expect("recover");
        assert_eq!(
            service.recover("alice", &recovery_code).await,
            Err(TotpError::InvalidRecoveryCode)
        );
        assert_eq!(
            service
                .regenerate_recovery_codes("alice")
                .await
                .expect("regenerate")
                .len(),
            10
        );
        service.disable("alice").await.expect("disable");
        assert_eq!(
            service.verify("alice", &next).await,
            Err(TotpError::NotEnrolled)
        );
    }
}
