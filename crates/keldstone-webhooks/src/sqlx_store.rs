//! Optional SQLx persistence for webhook endpoints, secrets, and deliveries.
//!
//! The store uses three fixed tables with JSON/text columns for variable
//! fields and scalar columns for keys, status, counters, and timestamps.
//! Atomic operations run in a transaction with an optimistic update where
//! needed, so concurrent rotations, revocations, and failure recordings cannot
//! lose updates. Retention uses an additive terminal-status/endpoint index and
//! transactions; it never deletes queued or retrying deliveries.
//!
//! Signing-secret encryption at rest is optional. A store created with
//! [`SqlxWebhookStore::with_secret_cipher`] or
//! [`SqlxWebhookStore::with_secret_key_ring`] persists an authenticated
//! AES-256-GCM text envelope in the existing `secret_material` column and
//! decrypts it on read. Stores created with [`SqlxWebhookStore::new`] keep the
//! Keldstone 1.0 raw behavior. No schema change or migration column is needed.

use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone_jobs::JobId;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::{Database as SqlxDatabase, Pool, Row, Transaction};

use crate::crypto::{
    EncryptionKeyId, EncryptionKeyRingMetadata, SecretCipher, SecretRewrapFailure,
    SecretRewrapOutcome, SecretRewrapReport, WebhookSecretKeyRing, config_crypto_error,
    decrypt_secret_material, encrypt_secret_material, rewrap_secret_material, store_crypto_error,
};
use crate::error::{WebhookError, WebhookResult, safe_message};
use crate::model::{
    DeliveryId, DeliveryStatus, EndpointId, SecretKeyId, WebhookDelivery, WebhookEndpoint,
    WebhookSecret,
};
use crate::retention::{DeliveryRetentionPolicy, DeliveryRetentionReport};
use crate::store::{
    DeliveryFilter, EndpointFailureOutcome, EndpointFilter, SecretRevocation, SecretRotation,
    WebhookFuture, WebhookStore,
};

trait RowsAffected {
    fn rows_affected(&self) -> u64;
}

#[cfg(feature = "sqlite")]
impl RowsAffected for sqlx::sqlite::SqliteQueryResult {
    fn rows_affected(&self) -> u64 {
        sqlx::sqlite::SqliteQueryResult::rows_affected(self)
    }
}

#[cfg(feature = "postgres")]
impl RowsAffected for sqlx::postgres::PgQueryResult {
    fn rows_affected(&self) -> u64 {
        sqlx::postgres::PgQueryResult::rows_affected(self)
    }
}

#[cfg(feature = "mysql")]
impl RowsAffected for sqlx::mysql::MySqlQueryResult {
    fn rows_affected(&self) -> u64 {
        sqlx::mysql::MySqlQueryResult::rows_affected(self)
    }
}

const ENDPOINT_COLUMNS: &str = "id, owner_id, url, subscribed_topics, active, secret_keys, \
                                 consecutive_failures, disabled_at, disabled_reason, created_at, \
                                 updated_at";
const SECRET_COLUMNS: &str = "key_id, secret_material, created_at, retired_at, revoked_at";
const DELIVERY_COLUMNS: &str = "id, endpoint_id, event_id, topic, payload, status, attempts, \
                                 last_status_code, last_error, job_id, created_at, updated_at, \
                                 completed_at";

const ENDPOINTS_TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_webhook_endpoints (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    owner_id VARCHAR(200) NOT NULL,
    url VARCHAR(2048) NOT NULL,
    subscribed_topics TEXT NOT NULL,
    active BIGINT NOT NULL,
    secret_keys TEXT NOT NULL,
    consecutive_failures BIGINT NOT NULL,
    disabled_at BIGINT,
    disabled_reason TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
)"#;

const SECRETS_TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_webhook_secrets (
    key_id VARCHAR(64) PRIMARY KEY NOT NULL,
    secret_material TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    retired_at BIGINT,
    revoked_at BIGINT
)"#;

const DELIVERIES_TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_webhook_deliveries (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    endpoint_id VARCHAR(64) NOT NULL,
    event_id VARCHAR(128) NOT NULL,
    topic VARCHAR(200) NOT NULL,
    payload TEXT NOT NULL,
    status VARCHAR(32) NOT NULL,
    attempts BIGINT NOT NULL,
    last_status_code BIGINT,
    last_error TEXT,
    job_id VARCHAR(64),
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    completed_at BIGINT
)"#;

const STANDARD_SCHEMA_DDL: &[&str] = &[
    ENDPOINTS_TABLE_DDL,
    "CREATE INDEX IF NOT EXISTS keldstone_webhook_endpoints_owner \
     ON keldstone_webhook_endpoints (owner_id, active, created_at, id)",
    "CREATE INDEX IF NOT EXISTS keldstone_webhook_endpoints_active \
     ON keldstone_webhook_endpoints (active, disabled_at, created_at, id)",
    SECRETS_TABLE_DDL,
    DELIVERIES_TABLE_DDL,
    "CREATE INDEX IF NOT EXISTS keldstone_webhook_deliveries_endpoint \
     ON keldstone_webhook_deliveries (endpoint_id, status, created_at, id)",
    "CREATE INDEX IF NOT EXISTS keldstone_webhook_deliveries_status \
     ON keldstone_webhook_deliveries (status, created_at, id)",
    "CREATE INDEX IF NOT EXISTS keldstone_webhook_deliveries_created \
     ON keldstone_webhook_deliveries (created_at, id)",
];

const MYSQL_ENDPOINTS_TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_webhook_endpoints (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    owner_id VARCHAR(200) NOT NULL,
    url VARCHAR(2048) NOT NULL,
    subscribed_topics TEXT NOT NULL,
    active BIGINT NOT NULL,
    secret_keys TEXT NOT NULL,
    consecutive_failures BIGINT NOT NULL,
    disabled_at BIGINT,
    disabled_reason TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    INDEX keldstone_webhook_endpoints_owner (owner_id, active, created_at, id),
    INDEX keldstone_webhook_endpoints_active (active, disabled_at, created_at, id)
)"#;

const MYSQL_DELIVERIES_TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_webhook_deliveries (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    endpoint_id VARCHAR(64) NOT NULL,
    event_id VARCHAR(128) NOT NULL,
    topic VARCHAR(200) NOT NULL,
    payload LONGTEXT NOT NULL,
    status VARCHAR(32) NOT NULL,
    attempts BIGINT NOT NULL,
    last_status_code BIGINT,
    last_error TEXT,
    job_id VARCHAR(64),
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    completed_at BIGINT,
    INDEX keldstone_webhook_deliveries_endpoint (endpoint_id, status, created_at, id),
    INDEX keldstone_webhook_deliveries_status (status, created_at, id),
    INDEX keldstone_webhook_deliveries_created (created_at, id)
)"#;

const MYSQL_SCHEMA_DDL: &[&str] = &[
    MYSQL_ENDPOINTS_TABLE_DDL,
    SECRETS_TABLE_DDL,
    MYSQL_DELIVERIES_TABLE_DDL,
];

const STANDARD_RETENTION_INDEX_DDL: &str = r#"
CREATE INDEX IF NOT EXISTS keldstone_webhook_deliveries_retention
    ON keldstone_webhook_deliveries (status, endpoint_id, created_at, id)"#;

const MYSQL_RETENTION_INDEX_DDL: &str = r#"
CREATE INDEX keldstone_webhook_deliveries_retention
    ON keldstone_webhook_deliveries (status, endpoint_id, created_at, id)"#;

/// Fixed webhook table and index DDL for SQLite and PostgreSQL.
///
/// Index statements use `CREATE INDEX IF NOT EXISTS`. The additive retention
/// index is exposed separately as [`WEBHOOK_RETENTION_INDEX_SQL`] and is
/// created by [`setup_retention_indexes`].
pub const WEBHOOK_SCHEMA_SQL: &[&str] = STANDARD_SCHEMA_DDL;

/// Fixed webhook table DDL for MySQL.
///
/// MySQL uses inline index definitions in the table DDL. The additive
/// retention index is exposed as [`WEBHOOK_RETENTION_INDEX_MYSQL_SQL`].
pub const WEBHOOK_SCHEMA_MYSQL_SQL: &[&str] = MYSQL_SCHEMA_DDL;

/// Additive webhook delivery retention index for SQLite and PostgreSQL.
pub const WEBHOOK_RETENTION_INDEX_SQL: &str = STANDARD_RETENTION_INDEX_DDL;

/// Additive webhook delivery retention index for MySQL.
///
/// MySQL does not support `CREATE INDEX IF NOT EXISTS`; the setup helper
/// treats a duplicate-index error as success.
pub const WEBHOOK_RETENTION_INDEX_MYSQL_SQL: &str = MYSQL_RETENTION_INDEX_DDL;

fn schema_ddl<DB: SqlxDatabase>() -> &'static [&'static str] {
    if DB::NAME == "MySQL" {
        WEBHOOK_SCHEMA_MYSQL_SQL
    } else {
        WEBHOOK_SCHEMA_SQL
    }
}

/// Create the fixed webhook tables and indexes for any supported SQLx
/// database.
///
/// SQLite and PostgreSQL index DDL is idempotent; MySQL uses inline index
/// definitions. The `secret_material` column stores raw signing material by
/// default, or an authenticated text envelope when the store is configured
/// with a [`SecretCipher`] or [`WebhookSecretKeyRing`]. The schema is unchanged
/// by encryption; protect the database and backups either way.
pub async fn setup<DB>(pool: &Pool<DB>) -> WebhookResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    for &ddl in schema_ddl::<DB>() {
        sqlx::query(ddl)
            .execute(pool)
            .await
            .map_err(|_| WebhookError::store("webhook schema setup failed"))?;
    }
    setup_retention_indexes(pool).await
}

/// Create the webhook schema on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_sqlite(pool: &sqlx::SqlitePool) -> WebhookResult<()> {
    setup(pool).await
}

/// Create the webhook schema on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_postgres(pool: &sqlx::PgPool) -> WebhookResult<()> {
    setup(pool).await
}

/// Create the webhook schema on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_mysql(pool: &sqlx::MySqlPool) -> WebhookResult<()> {
    setup(pool).await
}

/// Add the additive retention index to an existing webhook delivery table.
///
/// Version 1.0 tables need no schema-version change: the index is additive and
/// [`setup`] / the driver setup helpers call this function automatically.
/// Calling it directly on an already-indexed table is safe. SQLite and
/// PostgreSQL use `CREATE INDEX IF NOT EXISTS`; MySQL duplicate-index errors
/// are treated as success. The index supports terminal-status age scans and
/// per-endpoint retention ordering. No table is altered or dropped.
pub async fn setup_retention_indexes<DB>(pool: &Pool<DB>) -> WebhookResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    let mysql = DB::NAME == "MySQL";
    let ddl = if mysql {
        WEBHOOK_RETENTION_INDEX_MYSQL_SQL
    } else {
        WEBHOOK_RETENTION_INDEX_SQL
    };
    if let Err(error) = sqlx::query(ddl).execute(pool).await {
        if mysql && is_duplicate_mysql_index(&error) {
            return Ok(());
        }
        return Err(WebhookError::store("webhook retention index setup failed"));
    }
    Ok(())
}

/// Add the retention index on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_retention_indexes_sqlite(pool: &sqlx::SqlitePool) -> WebhookResult<()> {
    setup_retention_indexes(pool).await
}

/// Add the retention index on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_retention_indexes_postgres(pool: &sqlx::PgPool) -> WebhookResult<()> {
    setup_retention_indexes(pool).await
}

/// Add the retention index on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_retention_indexes_mysql(pool: &sqlx::MySqlPool) -> WebhookResult<()> {
    setup_retention_indexes(pool).await
}

/// Fixed-schema SQLx implementation of [`WebhookStore`].
///
/// The store is generic over SQLite, PostgreSQL, and MySQL. It is safe to clone
/// and share; all writes that must not lose updates use a transaction and an
/// optimistic compare-and-set on the affected endpoint or secret ring. Raw
/// signing secrets are returned by the store because signing requires them;
/// configured encryption decrypts them transparently while the database holds
/// an AES-256-GCM envelope. The model's `Debug` output remains redacted and
/// store errors never include stored values. The store implements explicit
/// terminal-only delivery retention through
/// [`WebhookStore::purge_deliveries`].
pub struct SqlxWebhookStore<DB>
where
    DB: SqlxDatabase,
{
    pool: Pool<DB>,
    secret_encryption: Arc<RwLock<Option<WebhookSecretKeyRing>>>,
}

impl<DB> Clone for SqlxWebhookStore<DB>
where
    DB: SqlxDatabase,
{
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
            secret_encryption: Arc::clone(&self.secret_encryption),
        }
    }
}

impl<DB> SqlxWebhookStore<DB>
where
    DB: SqlxDatabase,
{
    /// Create a store from an application-owned SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self {
            pool,
            secret_encryption: Arc::new(RwLock::new(None)),
        }
    }

    /// Alias for [`SqlxWebhookStore::new`].
    pub fn from_pool(pool: Pool<DB>) -> Self {
        Self::new(pool)
    }

    /// Borrow the pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }

    /// Configure the store to encrypt signing secrets with one caller-provided
    /// key.
    ///
    /// Existing stores without a cipher persist raw signing material for
    /// backwards compatibility. Once a cipher is configured, new secrets and
    /// rotations are encrypted before they reach the `secret_material` column
    /// and decrypted when read through [`WebhookStore::get_secret`]. Unversioned
    /// legacy rows require [`SecretCipher::with_legacy_plaintext`] until they
    /// are rewrapped. No schema change is required: envelopes use the existing
    /// `secret_material TEXT` column.
    pub fn with_secret_cipher(self, cipher: SecretCipher) -> Self {
        self.with_secret_key_ring(cipher.into_key_ring())
    }

    /// Configure the store with a versioned secret-encryption key ring.
    ///
    /// The ring's active key encrypts new secrets; older keys remain available
    /// for decryption. Use [`SqlxWebhookStore::configure_secret_key_ring`] or
    /// the key-management methods to rotate a live store.
    pub fn with_secret_key_ring(self, key_ring: WebhookSecretKeyRing) -> Self {
        self.configure_secret_key_ring(key_ring);
        self
    }

    /// Replace the secret-encryption key ring on this store and its clones.
    ///
    /// Clones share the same key-ring configuration. Replacing the ring does
    /// not rewrite stored ciphertext; use the rewrap methods after rotating the
    /// active key.
    pub fn configure_secret_key_ring(&self, key_ring: WebhookSecretKeyRing) {
        *self
            .secret_encryption
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(key_ring);
    }

    /// Safe metadata for the configured key ring, or `None` when encryption is
    /// disabled.
    pub fn secret_encryption_metadata(&self) -> Option<EncryptionKeyRingMetadata> {
        self.secret_ring().map(|ring| ring.metadata())
    }

    /// Whether explicit legacy plaintext reading is enabled.
    pub fn secret_legacy_plaintext_enabled(&self) -> bool {
        self.secret_ring()
            .is_some_and(|ring| ring.legacy_plaintext_enabled())
    }

    /// Add a decrypt-only secret-encryption key.
    ///
    /// The store must already have a key ring configured. Activate the key with
    /// [`SqlxWebhookStore::activate_secret_encryption_key`] before it is used
    /// for new encryptions.
    pub fn add_secret_encryption_key(
        &self,
        key_id: EncryptionKeyId,
        key: [u8; 32],
    ) -> WebhookResult<()> {
        self.with_secret_ring_mut(|ring| ring.add_key(key_id, key).map_err(config_crypto_error))
    }

    /// Make an existing secret-encryption key active for new encryptions.
    pub fn activate_secret_encryption_key(&self, key_id: &EncryptionKeyId) -> WebhookResult<()> {
        self.with_secret_ring_mut(|ring| ring.activate_key(key_id).map_err(config_crypto_error))
    }

    /// Add and activate a new secret-encryption key in one operation.
    ///
    /// The previous active key remains available for decryption until it is
    /// retired after a rewrap.
    pub fn rotate_secret_encryption_key(
        &self,
        key_id: EncryptionKeyId,
        key: [u8; 32],
    ) -> WebhookResult<()> {
        self.with_secret_ring_mut(|ring| {
            ring.add_key(key_id.clone(), key)
                .map_err(config_crypto_error)?;
            ring.activate_key(&key_id).map_err(config_crypto_error)
        })
    }

    /// Retire a decrypt-only secret-encryption key.
    ///
    /// Ciphertext that still references the retired key becomes unreadable.
    /// Rewrap all secrets before retiring a key.
    pub fn retire_secret_encryption_key(&self, key_id: &EncryptionKeyId) -> WebhookResult<()> {
        self.with_secret_ring_mut(|ring| ring.retire_key(key_id).map_err(config_crypto_error))
    }

    /// Enable or disable explicit reading of legacy plaintext rows.
    pub fn set_secret_legacy_plaintext(&self, enabled: bool) -> WebhookResult<()> {
        self.with_secret_ring_mut(|ring| {
            ring.set_legacy_plaintext(enabled);
            Ok(())
        })
    }

    fn secret_ring(&self) -> Option<WebhookSecretKeyRing> {
        self.secret_encryption
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn require_secret_ring(&self) -> WebhookResult<WebhookSecretKeyRing> {
        self.secret_ring().ok_or(WebhookError::Invalid(
            "webhook signing-secret encryption is not configured",
        ))
    }

    fn with_secret_ring_mut<T>(
        &self,
        operation: impl FnOnce(&mut WebhookSecretKeyRing) -> WebhookResult<T>,
    ) -> WebhookResult<T> {
        let mut guard = self
            .secret_encryption
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let ring = guard.as_mut().ok_or(WebhookError::Invalid(
            "webhook signing-secret encryption is not configured",
        ))?;
        operation(ring)
    }

    async fn begin_write(&self) -> WebhookResult<Transaction<'_, DB>> {
        let transaction = if DB::NAME == "SQLite" {
            self.pool.begin_with("BEGIN IMMEDIATE").await
        } else {
            self.pool.begin().await
        };
        transaction.map_err(|_| store_error())
    }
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

fn endpoint_by_id_sql<DB: SqlxDatabase>() -> String {
    query::<DB>(&format!(
        "SELECT {ENDPOINT_COLUMNS} FROM keldstone_webhook_endpoints WHERE id = ?"
    ))
}

fn secret_by_id_sql<DB: SqlxDatabase>() -> String {
    query::<DB>(&format!(
        "SELECT {SECRET_COLUMNS} FROM keldstone_webhook_secrets WHERE key_id = ?"
    ))
}

fn delivery_by_id_sql<DB: SqlxDatabase>() -> String {
    query::<DB>(&format!(
        "SELECT {DELIVERY_COLUMNS} FROM keldstone_webhook_deliveries WHERE id = ?"
    ))
}

fn store_error() -> WebhookError {
    WebhookError::store("webhook SQLx store operation failed")
}

fn data_error() -> WebhookError {
    WebhookError::store("webhook SQLx store data is invalid")
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database) => database.is_unique_violation(),
        _ => false,
    }
}

fn insert_error(error: sqlx::Error, conflict: &'static str) -> WebhookError {
    if is_unique_violation(&error) {
        WebhookError::Conflict(conflict)
    } else {
        store_error()
    }
}

fn is_duplicate_mysql_index(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database) => database.code().as_deref() == Some("1061"),
        _ => false,
    }
}

fn encode_json<T: Serialize>(value: &T, message: &'static str) -> WebhookResult<String> {
    serde_json::to_string(value).map_err(|_| WebhookError::store(message))
}

fn decode_json<T: DeserializeOwned>(value: &str, message: &'static str) -> WebhookResult<T> {
    serde_json::from_str(value).map_err(|_| WebhookError::store(message))
}

fn to_nanos(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX),
        Err(error) => {
            let duration = error.duration();
            match i64::try_from(duration.as_nanos()) {
                Ok(nanos) => -nanos,
                Err(_) => i64::MIN,
            }
        }
    }
}

fn from_nanos(nanos: i64) -> SystemTime {
    if nanos >= 0 {
        UNIX_EPOCH + Duration::from_nanos(nanos.unsigned_abs())
    } else {
        UNIX_EPOCH - Duration::from_nanos(nanos.unsigned_abs())
    }
}

fn endpoint_from_row<DB>(row: &<DB as SqlxDatabase>::Row) -> WebhookResult<WebhookEndpoint>
where
    DB: SqlxDatabase,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let topics_json: String = row.try_get(3).map_err(|_| data_error())?;
    let secret_keys_json: String = row.try_get(5).map_err(|_| data_error())?;
    let failures: i64 = row.try_get(6).map_err(|_| data_error())?;
    Ok(WebhookEndpoint {
        id: EndpointId::from(row.try_get::<String, _>(0).map_err(|_| data_error())?),
        owner_id: row.try_get(1).map_err(|_| data_error())?,
        url: row.try_get(2).map_err(|_| data_error())?,
        subscribed_topics: decode_json(
            &topics_json,
            "webhook endpoint topics could not be decoded",
        )?,
        active: row.try_get::<i64, _>(4).map_err(|_| data_error())? != 0,
        secret_keys: decode_json(
            &secret_keys_json,
            "webhook endpoint secret keys could not be decoded",
        )?,
        consecutive_failures: u32::try_from(failures).map_err(|_| data_error())?,
        disabled_at: row
            .try_get::<Option<i64>, _>(7)
            .map_err(|_| data_error())?
            .map(from_nanos),
        disabled_reason: row.try_get(8).map_err(|_| data_error())?,
        created_at: from_nanos(row.try_get::<i64, _>(9).map_err(|_| data_error())?),
        updated_at: from_nanos(row.try_get::<i64, _>(10).map_err(|_| data_error())?),
    })
}

fn secret_from_row<DB>(row: &<DB as SqlxDatabase>::Row) -> WebhookResult<WebhookSecret>
where
    DB: SqlxDatabase,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    Ok(WebhookSecret {
        key_id: SecretKeyId::from(row.try_get::<String, _>(0).map_err(|_| data_error())?),
        secret: row.try_get(1).map_err(|_| data_error())?,
        created_at: from_nanos(row.try_get::<i64, _>(2).map_err(|_| data_error())?),
        retired_at: row
            .try_get::<Option<i64>, _>(3)
            .map_err(|_| data_error())?
            .map(from_nanos),
        revoked_at: row
            .try_get::<Option<i64>, _>(4)
            .map_err(|_| data_error())?
            .map(from_nanos),
    })
}

fn delivery_from_row<DB>(row: &<DB as SqlxDatabase>::Row) -> WebhookResult<WebhookDelivery>
where
    DB: SqlxDatabase,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let payload_json: String = row.try_get(4).map_err(|_| data_error())?;
    let status: String = row.try_get(5).map_err(|_| data_error())?;
    let attempts: i64 = row.try_get(6).map_err(|_| data_error())?;
    let status_code: Option<i64> = row.try_get(7).map_err(|_| data_error())?;
    Ok(WebhookDelivery {
        id: DeliveryId::from(row.try_get::<String, _>(0).map_err(|_| data_error())?),
        endpoint_id: EndpointId::from(row.try_get::<String, _>(1).map_err(|_| data_error())?),
        event_id: row.try_get(2).map_err(|_| data_error())?,
        topic: row.try_get(3).map_err(|_| data_error())?,
        payload: decode_json(
            &payload_json,
            "webhook delivery payload could not be decoded",
        )?,
        status: parse_delivery_status(&status)?,
        attempts: u32::try_from(attempts).map_err(|_| data_error())?,
        last_status_code: status_code
            .map(|code| u16::try_from(code).map_err(|_| data_error()))
            .transpose()?,
        last_error: row.try_get(8).map_err(|_| data_error())?,
        job_id: row
            .try_get::<Option<String>, _>(9)
            .map_err(|_| data_error())?
            .map(JobId::from),
        created_at: from_nanos(row.try_get::<i64, _>(10).map_err(|_| data_error())?),
        updated_at: from_nanos(row.try_get::<i64, _>(11).map_err(|_| data_error())?),
        completed_at: row
            .try_get::<Option<i64>, _>(12)
            .map_err(|_| data_error())?
            .map(from_nanos),
    })
}

fn parse_delivery_status(status: &str) -> WebhookResult<DeliveryStatus> {
    match status {
        "queued" => Ok(DeliveryStatus::Queued),
        "failed" => Ok(DeliveryStatus::Failed),
        "succeeded" => Ok(DeliveryStatus::Succeeded),
        "dead_lettered" => Ok(DeliveryStatus::DeadLettered),
        _ => Err(data_error()),
    }
}

async fn insert_endpoint_in_transaction<DB>(
    transaction: &mut Transaction<'_, DB>,
    endpoint: WebhookEndpoint,
) -> WebhookResult<()>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<String>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<i64>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
{
    let topics = encode_json(
        &endpoint.subscribed_topics,
        "webhook endpoint topics could not be encoded",
    )?;
    let secret_keys = encode_json(
        &endpoint.secret_keys,
        "webhook endpoint secret keys could not be encoded",
    )?;
    let sql = query::<DB>(
        "INSERT INTO keldstone_webhook_endpoints \
         (id, owner_id, url, subscribed_topics, active, secret_keys, \
          consecutive_failures, disabled_at, disabled_reason, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    );
    sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(endpoint.id.as_str().to_owned())
        .bind(endpoint.owner_id)
        .bind(endpoint.url)
        .bind(topics)
        .bind(i64::from(endpoint.active))
        .bind(secret_keys)
        .bind(i64::from(endpoint.consecutive_failures))
        .bind(endpoint.disabled_at.map(to_nanos))
        .bind(endpoint.disabled_reason)
        .bind(to_nanos(endpoint.created_at))
        .bind(to_nanos(endpoint.updated_at))
        .execute(&mut **transaction)
        .await
        .map_err(|error| insert_error(error, "webhook endpoint already exists"))?;
    Ok(())
}

async fn insert_secret_in_transaction<DB>(
    transaction: &mut Transaction<'_, DB>,
    secret: &WebhookSecret,
    stored_material: String,
) -> WebhookResult<()>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<i64>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
{
    let sql = query::<DB>(
        "INSERT INTO keldstone_webhook_secrets \
         (key_id, secret_material, created_at, retired_at, revoked_at) \
         VALUES (?, ?, ?, ?, ?)",
    );
    sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(secret.key_id.as_str().to_owned())
        .bind(stored_material)
        .bind(to_nanos(secret.created_at))
        .bind(secret.retired_at.map(to_nanos))
        .bind(secret.revoked_at.map(to_nanos))
        .execute(&mut **transaction)
        .await
        .map_err(|error| insert_error(error, "webhook secret already exists"))?;
    Ok(())
}

impl<DB> WebhookStore for SqlxWebhookStore<DB>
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
    <DB as SqlxDatabase>::QueryResult: RowsAffected,
{
    fn insert_endpoint_with_secret(
        &self,
        endpoint: WebhookEndpoint,
        secret: WebhookSecret,
    ) -> WebhookFuture<'_, ()> {
        Box::pin(async move {
            let ring = self.secret_ring();
            let stored_material =
                encrypt_secret_material(ring.as_ref(), &secret.key_id, &secret.secret)?;
            let mut transaction = self.begin_write().await?;
            let result = async {
                insert_secret_in_transaction::<DB>(&mut transaction, &secret, stored_material)
                    .await?;
                insert_endpoint_in_transaction::<DB>(&mut transaction, endpoint).await?;
                Ok(())
            }
            .await;
            match result {
                Ok(()) => {
                    transaction.commit().await.map_err(|_| store_error())?;
                    Ok(())
                }
                Err(error) => {
                    let _ = transaction.rollback().await;
                    Err(error)
                }
            }
        })
    }

    fn insert_endpoint(&self, endpoint: WebhookEndpoint) -> WebhookFuture<'_, ()> {
        Box::pin(async move {
            let topics = encode_json(
                &endpoint.subscribed_topics,
                "webhook endpoint topics could not be encoded",
            )?;
            let secret_keys = encode_json(
                &endpoint.secret_keys,
                "webhook endpoint secret keys could not be encoded",
            )?;
            let sql = query::<DB>(
                "INSERT INTO keldstone_webhook_endpoints \
                 (id, owner_id, url, subscribed_topics, active, secret_keys, \
                  consecutive_failures, disabled_at, disabled_reason, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(endpoint.id.as_str().to_owned())
                .bind(endpoint.owner_id)
                .bind(endpoint.url)
                .bind(topics)
                .bind(i64::from(endpoint.active))
                .bind(secret_keys)
                .bind(i64::from(endpoint.consecutive_failures))
                .bind(endpoint.disabled_at.map(to_nanos))
                .bind(endpoint.disabled_reason)
                .bind(to_nanos(endpoint.created_at))
                .bind(to_nanos(endpoint.updated_at))
                .execute(&self.pool)
                .await
                .map_err(|error| insert_error(error, "webhook endpoint already exists"))?;
            Ok(())
        })
    }

    fn get_endpoint<'a>(
        &'a self,
        id: &'a EndpointId,
    ) -> WebhookFuture<'a, Option<WebhookEndpoint>> {
        Box::pin(async move {
            let sql = endpoint_by_id_sql::<DB>();
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id.as_str().to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| store_error())?;
            row.map(|row| endpoint_from_row::<DB>(&row)).transpose()
        })
    }

    fn list_endpoints(&self, filter: EndpointFilter) -> WebhookFuture<'_, Vec<WebhookEndpoint>> {
        Box::pin(async move {
            let EndpointFilter {
                owner_id,
                active_only,
                topic,
                limit,
            } = filter;
            let limit = limit.unwrap_or(MAX_LIST_LIMIT).clamp(1, MAX_LIST_LIMIT);
            let topic_filter = topic.is_some();
            let mut statement =
                format!("SELECT {ENDPOINT_COLUMNS} FROM keldstone_webhook_endpoints");
            let mut conditions = Vec::new();
            if owner_id.is_some() {
                conditions.push("owner_id = ?");
            }
            if active_only {
                conditions.push("active = 1 AND disabled_at IS NULL");
            }
            if !conditions.is_empty() {
                statement.push_str(" WHERE ");
                statement.push_str(&conditions.join(" AND "));
            }
            statement.push_str(" ORDER BY created_at ASC, id ASC");
            if !topic_filter {
                statement.push_str(" LIMIT ?");
            }
            let sql = query::<DB>(&statement);
            let mut query = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()));
            if let Some(owner_id) = owner_id {
                query = query.bind(owner_id);
            }
            if !topic_filter {
                query = query.bind(i64::try_from(limit).unwrap_or(i64::MAX));
            }
            let rows = query
                .fetch_all(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let mut endpoints = Vec::with_capacity(rows.len());
            for row in rows {
                endpoints.push(endpoint_from_row::<DB>(&row)?);
            }
            if let Some(topic) = topic {
                endpoints.retain(|endpoint| endpoint.is_subscribed_to(&topic));
                endpoints.truncate(limit);
            }
            Ok(endpoints)
        })
    }

    fn update_endpoint(&self, endpoint: WebhookEndpoint) -> WebhookFuture<'_, ()> {
        Box::pin(async move {
            let topics = encode_json(
                &endpoint.subscribed_topics,
                "webhook endpoint topics could not be encoded",
            )?;
            let secret_keys = encode_json(
                &endpoint.secret_keys,
                "webhook endpoint secret keys could not be encoded",
            )?;
            let sql = query::<DB>(
                "UPDATE keldstone_webhook_endpoints SET owner_id = ?, url = ?, \
                 subscribed_topics = ?, active = ?, secret_keys = ?, \
                 consecutive_failures = ?, disabled_at = ?, disabled_reason = ?, \
                 created_at = ?, updated_at = ? WHERE id = ?",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(endpoint.owner_id)
                .bind(endpoint.url)
                .bind(topics)
                .bind(i64::from(endpoint.active))
                .bind(secret_keys)
                .bind(i64::from(endpoint.consecutive_failures))
                .bind(endpoint.disabled_at.map(to_nanos))
                .bind(endpoint.disabled_reason)
                .bind(to_nanos(endpoint.created_at))
                .bind(to_nanos(endpoint.updated_at))
                .bind(endpoint.id.as_str().to_owned())
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            if result.rows_affected() == 0 {
                return Err(WebhookError::NotFound);
            }
            Ok(())
        })
    }

    fn delete_endpoint<'a>(&'a self, id: &'a EndpointId) -> WebhookFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>("DELETE FROM keldstone_webhook_endpoints WHERE id = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id.as_str().to_owned())
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            Ok(())
        })
    }

    fn delete_endpoint_with_secrets<'a>(
        &'a self,
        id: &'a EndpointId,
        secret_key_ids: &'a [SecretKeyId],
    ) -> WebhookFuture<'a, ()> {
        Box::pin(async move {
            let mut transaction = self.begin_write().await?;
            let result = async {
                let sql = query::<DB>("DELETE FROM keldstone_webhook_endpoints WHERE id = ?");
                sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(id.as_str().to_owned())
                    .execute(&mut *transaction)
                    .await
                    .map_err(|_| store_error())?;
                for key_id in secret_key_ids {
                    let sql = query::<DB>("DELETE FROM keldstone_webhook_secrets WHERE key_id = ?");
                    sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                        .bind(key_id.as_str().to_owned())
                        .execute(&mut *transaction)
                        .await
                        .map_err(|_| store_error())?;
                }
                Ok(())
            }
            .await;
            match result {
                Ok(()) => {
                    transaction.commit().await.map_err(|_| store_error())?;
                    Ok(())
                }
                Err(error) => {
                    let _ = transaction.rollback().await;
                    Err(error)
                }
            }
        })
    }

    fn record_endpoint_failure<'a>(
        &'a self,
        id: &'a EndpointId,
        max_consecutive_failures: u32,
        disabled_reason: &'a str,
        now: SystemTime,
    ) -> WebhookFuture<'a, EndpointFailureOutcome> {
        Box::pin(async move {
            let mut transaction = self.begin_write().await?;
            let outcome = record_endpoint_failure_in_transaction::<DB>(
                &mut transaction,
                id,
                max_consecutive_failures,
                disabled_reason,
                now,
            )
            .await;
            match outcome {
                Ok(outcome) => {
                    transaction.commit().await.map_err(|_| store_error())?;
                    Ok(outcome)
                }
                Err(error) => {
                    let _ = transaction.rollback().await;
                    Err(error)
                }
            }
        })
    }

    fn record_endpoint_success<'a>(
        &'a self,
        id: &'a EndpointId,
        now: SystemTime,
    ) -> WebhookFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "UPDATE keldstone_webhook_endpoints \
                 SET consecutive_failures = 0, updated_at = ? WHERE id = ?",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(to_nanos(now))
                .bind(id.as_str().to_owned())
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            Ok(())
        })
    }

    fn insert_secret(&self, secret: WebhookSecret) -> WebhookFuture<'_, ()> {
        Box::pin(async move {
            let ring = self.secret_ring();
            let stored_material =
                encrypt_secret_material(ring.as_ref(), &secret.key_id, &secret.secret)?;
            let sql = query::<DB>(
                "INSERT INTO keldstone_webhook_secrets \
                 (key_id, secret_material, created_at, retired_at, revoked_at) \
                 VALUES (?, ?, ?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(secret.key_id.as_str().to_owned())
                .bind(stored_material)
                .bind(to_nanos(secret.created_at))
                .bind(secret.retired_at.map(to_nanos))
                .bind(secret.revoked_at.map(to_nanos))
                .execute(&self.pool)
                .await
                .map_err(|error| insert_error(error, "webhook secret already exists"))?;
            Ok(())
        })
    }

    fn get_secret<'a>(
        &'a self,
        key_id: &'a SecretKeyId,
    ) -> WebhookFuture<'a, Option<WebhookSecret>> {
        Box::pin(async move {
            let sql = secret_by_id_sql::<DB>();
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(key_id.as_str().to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let mut secret = row.map(|row| secret_from_row::<DB>(&row)).transpose()?;
            if let Some(secret) = &mut secret {
                let ring = self.secret_ring();
                secret.secret =
                    decrypt_secret_material(ring.as_ref(), &secret.key_id, &secret.secret)?;
            }
            Ok(secret)
        })
    }

    fn update_secret(&self, secret: WebhookSecret) -> WebhookFuture<'_, ()> {
        Box::pin(async move {
            let ring = self.secret_ring();
            let stored_material =
                encrypt_secret_material(ring.as_ref(), &secret.key_id, &secret.secret)?;
            let sql = query::<DB>(
                "UPDATE keldstone_webhook_secrets SET secret_material = ?, created_at = ?, \
                 retired_at = ?, revoked_at = ? WHERE key_id = ?",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(stored_material)
                .bind(to_nanos(secret.created_at))
                .bind(secret.retired_at.map(to_nanos))
                .bind(secret.revoked_at.map(to_nanos))
                .bind(secret.key_id.as_str().to_owned())
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            if result.rows_affected() == 0 {
                return Err(WebhookError::NotFound);
            }
            Ok(())
        })
    }

    fn delete_secret<'a>(&'a self, key_id: &'a SecretKeyId) -> WebhookFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>("DELETE FROM keldstone_webhook_secrets WHERE key_id = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(key_id.as_str().to_owned())
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            Ok(())
        })
    }

    fn rotate_endpoint_secret(
        &self,
        rotation: SecretRotation,
    ) -> WebhookFuture<'_, WebhookEndpoint> {
        Box::pin(async move {
            let ring = self.secret_ring();
            let new_secret_material = encrypt_secret_material(
                ring.as_ref(),
                &rotation.new_secret.key_id,
                &rotation.new_secret.secret,
            )?;
            let mut attempts = 0_usize;
            loop {
                attempts += 1;
                let mut transaction = self.begin_write().await?;
                let outcome = rotate_endpoint_secret_in_transaction::<DB>(
                    &mut transaction,
                    &rotation,
                    &new_secret_material,
                )
                .await;
                match outcome {
                    Ok(SecretWrite::Updated(endpoint)) => {
                        transaction.commit().await.map_err(|_| store_error())?;
                        return Ok(endpoint);
                    }
                    Ok(SecretWrite::Retry) => {
                        let _ = transaction.rollback().await;
                        if attempts >= MAX_OPTIMISTIC_WRITES {
                            return Err(WebhookError::Conflict(
                                "webhook endpoint was updated concurrently",
                            ));
                        }
                    }
                    Err(error) => {
                        let _ = transaction.rollback().await;
                        return Err(error);
                    }
                }
            }
        })
    }

    fn revoke_endpoint_secret(
        &self,
        revocation: SecretRevocation,
    ) -> WebhookFuture<'_, WebhookEndpoint> {
        Box::pin(async move {
            let mut attempts = 0_usize;
            loop {
                attempts += 1;
                let mut transaction = self.begin_write().await?;
                let outcome =
                    revoke_endpoint_secret_in_transaction::<DB>(&mut transaction, &revocation)
                        .await;
                match outcome {
                    Ok(SecretWrite::Updated(endpoint)) => {
                        transaction.commit().await.map_err(|_| store_error())?;
                        return Ok(endpoint);
                    }
                    Ok(SecretWrite::Retry) => {
                        let _ = transaction.rollback().await;
                        if attempts >= MAX_OPTIMISTIC_WRITES {
                            return Err(WebhookError::Conflict(
                                "webhook endpoint was updated concurrently",
                            ));
                        }
                    }
                    Err(error) => {
                        let _ = transaction.rollback().await;
                        return Err(error);
                    }
                }
            }
        })
    }

    fn insert_delivery(&self, delivery: WebhookDelivery) -> WebhookFuture<'_, ()> {
        Box::pin(async move {
            let payload = encode_json(
                &delivery.payload,
                "webhook delivery payload could not be encoded",
            )?;
            let sql = query::<DB>(
                "INSERT INTO keldstone_webhook_deliveries \
                 (id, endpoint_id, event_id, topic, payload, status, attempts, \
                  last_status_code, last_error, job_id, created_at, updated_at, completed_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(delivery.id.as_str().to_owned())
                .bind(delivery.endpoint_id.as_str().to_owned())
                .bind(delivery.event_id)
                .bind(delivery.topic)
                .bind(payload)
                .bind(delivery.status.as_str().to_owned())
                .bind(i64::from(delivery.attempts))
                .bind(delivery.last_status_code.map(i64::from))
                .bind(delivery.last_error)
                .bind(delivery.job_id.map(|id| id.as_str().to_owned()))
                .bind(to_nanos(delivery.created_at))
                .bind(to_nanos(delivery.updated_at))
                .bind(delivery.completed_at.map(to_nanos))
                .execute(&self.pool)
                .await
                .map_err(|error| insert_error(error, "webhook delivery already exists"))?;
            Ok(())
        })
    }

    fn get_delivery<'a>(
        &'a self,
        id: &'a DeliveryId,
    ) -> WebhookFuture<'a, Option<WebhookDelivery>> {
        Box::pin(async move {
            let sql = delivery_by_id_sql::<DB>();
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id.as_str().to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| store_error())?;
            row.map(|row| delivery_from_row::<DB>(&row)).transpose()
        })
    }

    fn list_deliveries(&self, filter: DeliveryFilter) -> WebhookFuture<'_, Vec<WebhookDelivery>> {
        Box::pin(async move {
            let DeliveryFilter {
                endpoint_id,
                status,
                limit,
            } = filter;
            let limit = limit.unwrap_or(MAX_LIST_LIMIT).clamp(1, MAX_LIST_LIMIT);
            let mut statement =
                format!("SELECT {DELIVERY_COLUMNS} FROM keldstone_webhook_deliveries");
            let mut conditions = Vec::new();
            if endpoint_id.is_some() {
                conditions.push("endpoint_id = ?");
            }
            if status.is_some() {
                conditions.push("status = ?");
            }
            if !conditions.is_empty() {
                statement.push_str(" WHERE ");
                statement.push_str(&conditions.join(" AND "));
            }
            statement.push_str(" ORDER BY created_at DESC, id DESC LIMIT ?");
            let sql = query::<DB>(&statement);
            let mut query = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()));
            if let Some(endpoint_id) = endpoint_id {
                query = query.bind(endpoint_id.as_str().to_owned());
            }
            if let Some(status) = status {
                query = query.bind(status.as_str().to_owned());
            }
            query = query.bind(i64::try_from(limit).unwrap_or(i64::MAX));
            let rows = query
                .fetch_all(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let mut deliveries = Vec::with_capacity(rows.len());
            for row in rows {
                deliveries.push(delivery_from_row::<DB>(&row)?);
            }
            Ok(deliveries)
        })
    }

    fn list_deliveries_without_job_id(
        &self,
        limit: usize,
    ) -> WebhookFuture<'_, Vec<WebhookDelivery>> {
        Box::pin(async move {
            let limit = limit.clamp(1, MAX_LIST_LIMIT);
            let sql = query::<DB>(&format!(
                "SELECT {DELIVERY_COLUMNS} FROM keldstone_webhook_deliveries \
                 WHERE status IN ('queued', 'failed') AND job_id IS NULL \
                 ORDER BY created_at ASC, id ASC LIMIT ?"
            ));
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(i64::try_from(limit).unwrap_or(i64::MAX))
                .fetch_all(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let mut deliveries = Vec::with_capacity(rows.len());
            for row in rows {
                deliveries.push(delivery_from_row::<DB>(&row)?);
            }
            Ok(deliveries)
        })
    }

    fn update_delivery(&self, delivery: WebhookDelivery) -> WebhookFuture<'_, ()> {
        Box::pin(async move {
            let payload = encode_json(
                &delivery.payload,
                "webhook delivery payload could not be encoded",
            )?;
            let sql = query::<DB>(
                "UPDATE keldstone_webhook_deliveries SET endpoint_id = ?, event_id = ?, \
                 topic = ?, payload = ?, status = ?, attempts = ?, last_status_code = ?, \
                 last_error = ?, job_id = ?, created_at = ?, updated_at = ?, \
                 completed_at = ? WHERE id = ?",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(delivery.endpoint_id.as_str().to_owned())
                .bind(delivery.event_id)
                .bind(delivery.topic)
                .bind(payload)
                .bind(delivery.status.as_str().to_owned())
                .bind(i64::from(delivery.attempts))
                .bind(delivery.last_status_code.map(i64::from))
                .bind(delivery.last_error)
                .bind(delivery.job_id.map(|id| id.as_str().to_owned()))
                .bind(to_nanos(delivery.created_at))
                .bind(to_nanos(delivery.updated_at))
                .bind(delivery.completed_at.map(to_nanos))
                .bind(delivery.id.as_str().to_owned())
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            if result.rows_affected() == 0 {
                return Err(WebhookError::NotFound);
            }
            Ok(())
        })
    }

    fn record_delivery_job<'a>(
        &'a self,
        id: &'a DeliveryId,
        job_id: &'a JobId,
        now: SystemTime,
    ) -> WebhookFuture<'a, Option<WebhookDelivery>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "UPDATE keldstone_webhook_deliveries SET job_id = ?, updated_at = ? \
                 WHERE id = ? AND job_id IS NULL AND status IN ('queued', 'failed')",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(job_id.as_str().to_owned())
                .bind(to_nanos(now))
                .bind(id.as_str().to_owned())
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            if result.rows_affected() == 0 {
                return Ok(None);
            }
            self.get_delivery(id).await
        })
    }

    fn purge_deliveries(
        &self,
        policy: DeliveryRetentionPolicy,
    ) -> WebhookFuture<'_, DeliveryRetentionReport> {
        Box::pin(async move {
            let endpoint_id = policy.endpoint_id().cloned();
            let limit = policy.max_removals_count();
            let mut remaining_budget = limit;
            let mut removed_by_age = 0_u64;
            let mut removed_by_count = 0_u64;
            let mut limit_reached = false;
            let mut transaction = self.begin_write().await?;

            if let Some(cutoff) = policy.older_than_cutoff() {
                let candidates = retention_age_candidates::<DB>(
                    &mut transaction,
                    endpoint_id.as_ref(),
                    cutoff,
                    remaining_budget.saturating_add(1),
                )
                .await?;
                if candidates.len() > remaining_budget {
                    limit_reached = true;
                }
                let selected = candidates.len().min(remaining_budget);
                if selected > 0 {
                    removed_by_age = retention_delete_ids::<DB>(
                        &mut transaction,
                        &candidates[..selected],
                        endpoint_id.as_ref(),
                        Some(cutoff),
                    )
                    .await?;
                    remaining_budget = remaining_budget.saturating_sub(selected);
                }
            }

            if let Some(keep) = policy.per_endpoint_limit() {
                let candidates = retention_count_candidates::<DB>(
                    &mut transaction,
                    endpoint_id.as_ref(),
                    keep,
                    remaining_budget.saturating_add(1),
                )
                .await?;
                if candidates.len() > remaining_budget {
                    limit_reached = true;
                }
                let selected = candidates.len().min(remaining_budget);
                if selected > 0 {
                    removed_by_count = retention_delete_ids::<DB>(
                        &mut transaction,
                        &candidates[..selected],
                        endpoint_id.as_ref(),
                        None,
                    )
                    .await?;
                }
            }

            let (remaining_terminal, retained_in_flight) =
                retention_counts::<DB>(&mut transaction, endpoint_id.as_ref()).await?;
            transaction.commit().await.map_err(|_| store_error())?;
            Ok(DeliveryRetentionReport {
                removed: removed_by_age + removed_by_count,
                removed_by_age,
                removed_by_count,
                remaining_terminal,
                retained_in_flight,
                limit_reached,
            })
        })
    }

    fn secret_encryption_metadata(&self) -> Option<EncryptionKeyRingMetadata> {
        SqlxWebhookStore::secret_encryption_metadata(self)
    }

    fn rewrap_secret<'a>(
        &'a self,
        key_id: &'a SecretKeyId,
    ) -> WebhookFuture<'a, SecretRewrapOutcome> {
        Box::pin(async move {
            let ring = self.require_secret_ring()?;
            let sql = secret_by_id_sql::<DB>();
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(key_id.as_str().to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let Some(row) = row else {
                return Err(WebhookError::NotFound);
            };
            let secret = secret_from_row::<DB>(&row)?;
            let result = rewrap_secret_material(&ring, &secret.key_id, &secret.secret)
                .map_err(store_crypto_error)?;
            if result.rewrapped {
                let update = query::<DB>(
                    "UPDATE keldstone_webhook_secrets SET secret_material = ? WHERE key_id = ?",
                );
                let affected = sqlx::query::<DB>(sqlx::AssertSqlSafe(update.as_str()))
                    .bind(result.material)
                    .bind(secret.key_id.as_str().to_owned())
                    .execute(&self.pool)
                    .await
                    .map_err(|_| store_error())?;
                if affected.rows_affected() == 0 {
                    return Err(WebhookError::NotFound);
                }
            }
            Ok(SecretRewrapOutcome {
                secret_key_id: secret.key_id,
                previous_encryption_key_id: result.previous_key_id,
                encryption_key_id: ring.active_key_id().clone(),
                rewrapped: result.rewrapped,
            })
        })
    }

    fn rewrap_secrets(&self) -> WebhookFuture<'_, SecretRewrapReport> {
        Box::pin(async move {
            let ring = self.require_secret_ring()?;
            let sql = query::<DB>(&format!(
                "SELECT {SECRET_COLUMNS} FROM keldstone_webhook_secrets ORDER BY key_id"
            ));
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .fetch_all(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let mut report = SecretRewrapReport::default();
            for row in rows {
                report.scanned += 1;
                let secret = secret_from_row::<DB>(&row)?;
                match rewrap_secret_material(&ring, &secret.key_id, &secret.secret) {
                    Ok(result) if result.rewrapped => {
                        let update = query::<DB>(
                            "UPDATE keldstone_webhook_secrets SET secret_material = ? \
                             WHERE key_id = ?",
                        );
                        match sqlx::query::<DB>(sqlx::AssertSqlSafe(update.as_str()))
                            .bind(result.material)
                            .bind(secret.key_id.as_str().to_owned())
                            .execute(&self.pool)
                            .await
                        {
                            Ok(affected) if affected.rows_affected() > 0 => {
                                report.rewrapped += 1;
                            }
                            Ok(_) => {
                                report.failed += 1;
                                report.failures.push(SecretRewrapFailure {
                                    secret_key_id: secret.key_id,
                                    error: WebhookError::store(
                                        "webhook signing secret was removed during rewrap",
                                    ),
                                });
                            }
                            Err(_) => {
                                report.failed += 1;
                                report.failures.push(SecretRewrapFailure {
                                    secret_key_id: secret.key_id,
                                    error: WebhookError::store(
                                        "webhook signing secret could not be rewrapped",
                                    ),
                                });
                            }
                        }
                    }
                    Ok(_) => {
                        report.unchanged += 1;
                    }
                    Err(error) => {
                        report.failed += 1;
                        report.failures.push(SecretRewrapFailure {
                            secret_key_id: secret.key_id,
                            error: store_crypto_error(error),
                        });
                    }
                }
            }
            Ok(report)
        })
    }
}

const MAX_LIST_LIMIT: usize = 10_000;
const MAX_OPTIMISTIC_WRITES: usize = 8;
const RETENTION_DELETE_BATCH: usize = 500;

enum SecretWrite {
    Updated(WebhookEndpoint),
    Retry,
}

async fn retention_age_candidates<DB>(
    transaction: &mut Transaction<'_, DB>,
    endpoint_id: Option<&EndpointId>,
    cutoff: SystemTime,
    limit: usize,
) -> WebhookResult<Vec<String>>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let mut statement = String::from(
        "SELECT id FROM keldstone_webhook_deliveries \
         WHERE status IN ('succeeded', 'dead_lettered')",
    );
    if endpoint_id.is_some() {
        statement.push_str(" AND endpoint_id = ?");
    }
    statement.push_str(" AND created_at < ? ORDER BY created_at ASC, id ASC LIMIT ?");
    let sql = query::<DB>(&statement);
    let mut query = sqlx::query_scalar::<DB, String>(sqlx::AssertSqlSafe(sql.as_str()));
    if let Some(endpoint_id) = endpoint_id {
        query = query.bind(endpoint_id.as_str().to_owned());
    }
    query = query
        .bind(to_nanos(cutoff))
        .bind(i64::try_from(limit).unwrap_or(i64::MAX));
    query
        .fetch_all(&mut **transaction)
        .await
        .map_err(|_| store_error())
}

async fn retention_count_candidates<DB>(
    transaction: &mut Transaction<'_, DB>,
    endpoint_id: Option<&EndpointId>,
    keep: usize,
    limit: usize,
) -> WebhookResult<Vec<String>>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let mut statement = String::from(
        "SELECT id FROM (\
         SELECT id, ROW_NUMBER() OVER (\
         PARTITION BY endpoint_id ORDER BY created_at DESC, id DESC\
         ) AS retention_rank \
         FROM keldstone_webhook_deliveries \
         WHERE status IN ('succeeded', 'dead_lettered')",
    );
    if endpoint_id.is_some() {
        statement.push_str(" AND endpoint_id = ?");
    }
    statement.push_str(
        ") AS keldstone_ranked WHERE retention_rank > ? \
         ORDER BY retention_rank DESC, id ASC LIMIT ?",
    );
    let sql = query::<DB>(&statement);
    let mut query = sqlx::query_scalar::<DB, String>(sqlx::AssertSqlSafe(sql.as_str()));
    if let Some(endpoint_id) = endpoint_id {
        query = query.bind(endpoint_id.as_str().to_owned());
    }
    query = query
        .bind(i64::try_from(keep).unwrap_or(i64::MAX))
        .bind(i64::try_from(limit).unwrap_or(i64::MAX));
    query
        .fetch_all(&mut **transaction)
        .await
        .map_err(|_| store_error())
}

async fn retention_delete_ids<DB>(
    transaction: &mut Transaction<'_, DB>,
    ids: &[String],
    endpoint_id: Option<&EndpointId>,
    cutoff: Option<SystemTime>,
) -> WebhookResult<u64>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    <DB as SqlxDatabase>::QueryResult: RowsAffected,
{
    let mut removed = 0_u64;
    for chunk in ids.chunks(RETENTION_DELETE_BATCH) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let mut statement = format!(
            "DELETE FROM keldstone_webhook_deliveries \
             WHERE id IN ({placeholders}) \
             AND status IN ('succeeded', 'dead_lettered')"
        );
        if endpoint_id.is_some() {
            statement.push_str(" AND endpoint_id = ?");
        }
        if cutoff.is_some() {
            statement.push_str(" AND created_at < ?");
        }
        let sql = query::<DB>(&statement);
        let mut delete = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()));
        for id in chunk {
            delete = delete.bind(id.clone());
        }
        if let Some(endpoint_id) = endpoint_id {
            delete = delete.bind(endpoint_id.as_str().to_owned());
        }
        if let Some(cutoff) = cutoff {
            delete = delete.bind(to_nanos(cutoff));
        }
        let result = delete
            .execute(&mut **transaction)
            .await
            .map_err(|_| store_error())?;
        removed += result.rows_affected();
    }
    Ok(removed)
}

async fn retention_counts<DB>(
    transaction: &mut Transaction<'_, DB>,
    endpoint_id: Option<&EndpointId>,
) -> WebhookResult<(u64, u64)>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let mut terminal_statement = String::from(
        "SELECT COUNT(*) FROM keldstone_webhook_deliveries \
         WHERE status IN ('succeeded', 'dead_lettered')",
    );
    let mut in_flight_statement = String::from(
        "SELECT COUNT(*) FROM keldstone_webhook_deliveries \
         WHERE status NOT IN ('succeeded', 'dead_lettered')",
    );
    if endpoint_id.is_some() {
        terminal_statement.push_str(" AND endpoint_id = ?");
        in_flight_statement.push_str(" AND endpoint_id = ?");
    }
    let terminal_sql = query::<DB>(&terminal_statement);
    let mut terminal = sqlx::query_scalar::<DB, i64>(sqlx::AssertSqlSafe(terminal_sql.as_str()));
    let in_flight_sql = query::<DB>(&in_flight_statement);
    let mut in_flight = sqlx::query_scalar::<DB, i64>(sqlx::AssertSqlSafe(in_flight_sql.as_str()));
    if let Some(endpoint_id) = endpoint_id {
        terminal = terminal.bind(endpoint_id.as_str().to_owned());
        in_flight = in_flight.bind(endpoint_id.as_str().to_owned());
    }
    let terminal = terminal
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    let in_flight = in_flight
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    Ok((
        u64::try_from(terminal).map_err(|_| data_error())?,
        u64::try_from(in_flight).map_err(|_| data_error())?,
    ))
}

async fn record_endpoint_failure_in_transaction<DB>(
    transaction: &mut Transaction<'_, DB>,
    id: &EndpointId,
    max_consecutive_failures: u32,
    disabled_reason: &str,
    now: SystemTime,
) -> WebhookResult<EndpointFailureOutcome>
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
    <DB as SqlxDatabase>::QueryResult: RowsAffected,
{
    let increment = query::<DB>(
        "UPDATE keldstone_webhook_endpoints \
         SET consecutive_failures = CASE WHEN consecutive_failures < ? \
         THEN consecutive_failures + 1 ELSE consecutive_failures END, \
         updated_at = ? WHERE id = ?",
    );
    let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(increment.as_str()))
        .bind(i64::from(u32::MAX))
        .bind(to_nanos(now))
        .bind(id.as_str().to_owned())
        .execute(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    if result.rows_affected() == 0 {
        return Err(WebhookError::NotFound);
    }

    let select = endpoint_by_id_sql::<DB>();
    let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(select.as_str()))
        .bind(id.as_str().to_owned())
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    let endpoint = endpoint_from_row::<DB>(&row)?;
    if !endpoint.is_enabled() || endpoint.consecutive_failures < max_consecutive_failures.max(1) {
        return Ok(EndpointFailureOutcome {
            endpoint,
            auto_disabled: false,
        });
    }

    let disable = query::<DB>(
        "UPDATE keldstone_webhook_endpoints \
         SET active = 0, disabled_at = ?, disabled_reason = ? \
         WHERE id = ? AND active = 1 AND disabled_at IS NULL",
    );
    let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(disable.as_str()))
        .bind(to_nanos(now))
        .bind(safe_message(disabled_reason.to_owned()))
        .bind(id.as_str().to_owned())
        .execute(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    let auto_disabled = result.rows_affected() > 0;

    let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(select.as_str()))
        .bind(id.as_str().to_owned())
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    Ok(EndpointFailureOutcome {
        endpoint: endpoint_from_row::<DB>(&row)?,
        auto_disabled,
    })
}

async fn rotate_endpoint_secret_in_transaction<DB>(
    transaction: &mut Transaction<'_, DB>,
    rotation: &SecretRotation,
    new_secret_material: &str,
) -> WebhookResult<SecretWrite>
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
    <DB as SqlxDatabase>::QueryResult: RowsAffected,
{
    let check = query::<DB>("SELECT 1 FROM keldstone_webhook_secrets WHERE key_id = ?");
    let existing = sqlx::query_scalar::<DB, i64>(sqlx::AssertSqlSafe(check.as_str()))
        .bind(rotation.new_secret.key_id.as_str().to_owned())
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    if existing.is_some() {
        return Err(WebhookError::Conflict("webhook secret already exists"));
    }

    let select = query::<DB>("SELECT secret_keys FROM keldstone_webhook_endpoints WHERE id = ?");
    let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(select.as_str()))
        .bind(rotation.endpoint_id.as_str().to_owned())
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    let Some(row) = row else {
        return Err(WebhookError::NotFound);
    };
    let stored_keys: String = row.try_get(0).map_err(|_| data_error())?;
    let old_keys: Vec<SecretKeyId> = decode_json(
        &stored_keys,
        "webhook endpoint secret keys could not be decoded",
    )?;
    if old_keys.first() != rotation.expected_current.as_ref() {
        return Err(WebhookError::Conflict(
            "webhook endpoint secret was rotated concurrently",
        ));
    }

    let retirement = if rotation.grace.is_zero() {
        None
    } else {
        Some(
            rotation
                .now
                .checked_add(rotation.grace)
                .ok_or(WebhookError::Invalid(
                    "webhook secret grace period is too large",
                ))?,
        )
    };

    let previous = old_keys.first().cloned();
    let mut new_keys = vec![rotation.new_secret.key_id.clone()];
    if retirement.is_some()
        && let Some(previous) = &previous
    {
        new_keys.push(previous.clone());
    }
    let new_keys_json = encode_json(
        &new_keys,
        "webhook endpoint secret keys could not be encoded",
    )?;

    let insert = query::<DB>(
        "INSERT INTO keldstone_webhook_secrets \
         (key_id, secret_material, created_at, retired_at, revoked_at) \
         VALUES (?, ?, ?, ?, ?)",
    );
    sqlx::query::<DB>(sqlx::AssertSqlSafe(insert.as_str()))
        .bind(rotation.new_secret.key_id.as_str().to_owned())
        .bind(new_secret_material.to_owned())
        .bind(to_nanos(rotation.new_secret.created_at))
        .bind(rotation.new_secret.retired_at.map(to_nanos))
        .bind(rotation.new_secret.revoked_at.map(to_nanos))
        .execute(&mut **transaction)
        .await
        .map_err(|error| insert_error(error, "webhook secret already exists"))?;

    let update = query::<DB>(
        "UPDATE keldstone_webhook_endpoints SET secret_keys = ?, updated_at = ? \
         WHERE id = ? AND secret_keys = ?",
    );
    let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(update.as_str()))
        .bind(new_keys_json)
        .bind(to_nanos(rotation.now))
        .bind(rotation.endpoint_id.as_str().to_owned())
        .bind(stored_keys)
        .execute(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    if result.rows_affected() == 0 {
        let exists = query::<DB>("SELECT 1 FROM keldstone_webhook_endpoints WHERE id = ?");
        let exists = sqlx::query_scalar::<DB, i64>(sqlx::AssertSqlSafe(exists.as_str()))
            .bind(rotation.endpoint_id.as_str().to_owned())
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|_| store_error())?;
        return if exists.is_some() {
            Ok(SecretWrite::Retry)
        } else {
            Err(WebhookError::NotFound)
        };
    }

    if let Some(previous) = &previous {
        match retirement {
            Some(retired_at) => {
                let update = query::<DB>(
                    "UPDATE keldstone_webhook_secrets SET retired_at = ? WHERE key_id = ?",
                );
                sqlx::query::<DB>(sqlx::AssertSqlSafe(update.as_str()))
                    .bind(to_nanos(retired_at))
                    .bind(previous.as_str().to_owned())
                    .execute(&mut **transaction)
                    .await
                    .map_err(|_| store_error())?;
            }
            None => {
                let update = query::<DB>(
                    "UPDATE keldstone_webhook_secrets SET revoked_at = ? WHERE key_id = ?",
                );
                sqlx::query::<DB>(sqlx::AssertSqlSafe(update.as_str()))
                    .bind(to_nanos(rotation.now))
                    .bind(previous.as_str().to_owned())
                    .execute(&mut **transaction)
                    .await
                    .map_err(|_| store_error())?;
            }
        }
    }
    for older in old_keys.iter().skip(1) {
        let update =
            query::<DB>("UPDATE keldstone_webhook_secrets SET revoked_at = ? WHERE key_id = ?");
        sqlx::query::<DB>(sqlx::AssertSqlSafe(update.as_str()))
            .bind(to_nanos(rotation.now))
            .bind(older.as_str().to_owned())
            .execute(&mut **transaction)
            .await
            .map_err(|_| store_error())?;
    }

    let select = endpoint_by_id_sql::<DB>();
    let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(select.as_str()))
        .bind(rotation.endpoint_id.as_str().to_owned())
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    Ok(SecretWrite::Updated(endpoint_from_row::<DB>(&row)?))
}

async fn revoke_endpoint_secret_in_transaction<DB>(
    transaction: &mut Transaction<'_, DB>,
    revocation: &SecretRevocation,
) -> WebhookResult<SecretWrite>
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
    <DB as SqlxDatabase>::QueryResult: RowsAffected,
{
    let select = query::<DB>("SELECT secret_keys FROM keldstone_webhook_endpoints WHERE id = ?");
    let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(select.as_str()))
        .bind(revocation.endpoint_id.as_str().to_owned())
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    let Some(row) = row else {
        return Err(WebhookError::NotFound);
    };
    let stored_keys: String = row.try_get(0).map_err(|_| data_error())?;
    let old_keys: Vec<SecretKeyId> = decode_json(
        &stored_keys,
        "webhook endpoint secret keys could not be decoded",
    )?;
    if old_keys.first() == Some(&revocation.key_id) {
        return Err(WebhookError::Invalid(
            "cannot revoke the current webhook signing secret; rotate it first",
        ));
    }
    if !old_keys.iter().any(|key| key == &revocation.key_id) {
        return Err(WebhookError::NotFound);
    }
    let new_keys: Vec<SecretKeyId> = old_keys
        .iter()
        .filter(|key| *key != &revocation.key_id)
        .cloned()
        .collect();
    let new_keys_json = encode_json(
        &new_keys,
        "webhook endpoint secret keys could not be encoded",
    )?;
    let update = query::<DB>(
        "UPDATE keldstone_webhook_endpoints SET secret_keys = ?, updated_at = ? \
         WHERE id = ? AND secret_keys = ?",
    );
    let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(update.as_str()))
        .bind(new_keys_json)
        .bind(to_nanos(revocation.now))
        .bind(revocation.endpoint_id.as_str().to_owned())
        .bind(stored_keys)
        .execute(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    if result.rows_affected() == 0 {
        let exists = query::<DB>("SELECT 1 FROM keldstone_webhook_endpoints WHERE id = ?");
        let exists = sqlx::query_scalar::<DB, i64>(sqlx::AssertSqlSafe(exists.as_str()))
            .bind(revocation.endpoint_id.as_str().to_owned())
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|_| store_error())?;
        return if exists.is_some() {
            Ok(SecretWrite::Retry)
        } else {
            Err(WebhookError::NotFound)
        };
    }
    let revoke =
        query::<DB>("UPDATE keldstone_webhook_secrets SET revoked_at = ? WHERE key_id = ?");
    sqlx::query::<DB>(sqlx::AssertSqlSafe(revoke.as_str()))
        .bind(to_nanos(revocation.now))
        .bind(revocation.key_id.as_str().to_owned())
        .execute(&mut **transaction)
        .await
        .map_err(|_| store_error())?;

    let select = endpoint_by_id_sql::<DB>();
    let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(select.as_str()))
        .bind(revocation.endpoint_id.as_str().to_owned())
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| store_error())?;
    Ok(SecretWrite::Updated(endpoint_from_row::<DB>(&row)?))
}
