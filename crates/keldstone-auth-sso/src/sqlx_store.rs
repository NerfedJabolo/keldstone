//! Fixed-schema SQLx storage for OIDC SSO connections and pending logins.
//!
//! The optional `sqlite`, `postgres`, and `mysql` features enable the matching
//! SQLx driver and setup helpers. Only encrypted client secrets and encrypted
//! pending-login values are persisted.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use keldstone_orgs::Role;
use sqlx::{Database as SqlxDatabase, Pool, Row};

use crate::error::{SsoError, SsoResult};
use crate::model::{EncryptedSsoSecret, PendingSsoLogin, SsoConnection, SsoConnectionRecord};
use crate::store::{SsoConnectionStore, SsoPendingStore, SsoStoreFuture, sort_records};
use crate::util::connection_config_key;

const CONNECTIONS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_sso_connections (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
organization_id VARCHAR(64) NOT NULL, \
display_name VARCHAR(128) NOT NULL, \
issuer_url VARCHAR(512) NOT NULL, \
client_id VARCHAR(255) NOT NULL, \
client_secret_ciphertext TEXT, \
client_secret_nonce VARCHAR(64), \
redirect_uri VARCHAR(512) NOT NULL, \
scopes TEXT NOT NULL, \
allowed_email_domains TEXT NOT NULL, \
auto_join BIGINT NOT NULL, \
default_role VARCHAR(16) NOT NULL, \
enabled BIGINT NOT NULL, \
created_at BIGINT NOT NULL, \
updated_at BIGINT NOT NULL, \
config_key VARCHAR(64) NOT NULL UNIQUE)";

const PENDING_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_sso_pending (\
state_hash VARCHAR(64) PRIMARY KEY NOT NULL, \
connection_id VARCHAR(64) NOT NULL, \
organization_id VARCHAR(64) NOT NULL, \
sealed_secret TEXT NOT NULL, \
sealed_nonce VARCHAR(64) NOT NULL, \
created_at BIGINT NOT NULL, \
expires_at BIGINT NOT NULL)";

const CONNECTION_COLUMNS: &str = "id, organization_id, display_name, issuer_url, client_id, \
client_secret_ciphertext, client_secret_nonce, redirect_uri, scopes, allowed_email_domains, \
auto_join, default_role, enabled, created_at, updated_at";

/// Fixed SSO table DDL in creation order.
pub const SSO_SCHEMA_SQL: &[&str] = &[CONNECTIONS_DDL, PENDING_DDL];

/// Row-count access for SQLx query results.
///
/// SQLx 0.9 exposes `rows_affected` only on each driver's concrete
/// `QueryResult`, so the generic stores use this helper trait as a bound. It is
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

/// Create the fixed SSO tables for any supported SQLx database.
///
/// The schema contains `keldstone_sso_connections` and `keldstone_sso_pending`.
/// Connection secrets are encrypted by the service before these methods are
/// called. The table is safe to create repeatedly; existing rows are never
/// modified.
pub async fn setup<DB>(pool: &Pool<DB>) -> SsoResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    for ddl in SSO_SCHEMA_SQL {
        sqlx::query(*ddl)
            .execute(pool)
            .await
            .map_err(|_| store_error())?;
    }
    Ok(())
}

/// Create the SSO tables on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_sqlite(pool: &sqlx::SqlitePool) -> SsoResult<()> {
    setup(pool).await
}

/// Create the SSO tables on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_postgres(pool: &sqlx::PgPool) -> SsoResult<()> {
    setup(pool).await
}

/// Create the SSO tables on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_mysql(pool: &sqlx::MySqlPool) -> SsoResult<()> {
    setup(pool).await
}

/// A fixed-schema SQLx implementation of the SSO stores.
///
/// The same store persists connections and pending logins. Pending records are
/// consumed by a conditional delete, so only one concurrent callback can
/// consume a state value and replay attempts return `None`.
pub struct SqlxSsoStore<DB: SqlxDatabase> {
    pool: Pool<DB>,
}

impl<DB: SqlxDatabase> Clone for SqlxSsoStore<DB> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB: SqlxDatabase> SqlxSsoStore<DB> {
    /// Wrap an application-owned SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Alias for [`SqlxSsoStore::new`].
    pub fn from_pool(pool: Pool<DB>) -> Self {
        Self::new(pool)
    }

    /// Borrow the pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }
}

fn store_error() -> SsoError {
    SsoError::internal("SSO store operation failed")
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|database| database.is_unique_violation())
}

fn as_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn as_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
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

fn encode_secret(secret: Option<&EncryptedSsoSecret>) -> (Option<String>, Option<String>) {
    match secret {
        Some(secret) => (
            Some(URL_SAFE_NO_PAD.encode(&secret.ciphertext)),
            Some(URL_SAFE_NO_PAD.encode(secret.nonce)),
        ),
        None => (None, None),
    }
}

fn decode_secret(
    ciphertext: Option<String>,
    nonce: Option<String>,
) -> SsoResult<Option<EncryptedSsoSecret>> {
    match (ciphertext, nonce) {
        (None, None) => Ok(None),
        (Some(ciphertext), Some(nonce)) => {
            let ciphertext = URL_SAFE_NO_PAD
                .decode(ciphertext)
                .map_err(|_| SsoError::internal("SSO store returned an invalid secret"))?;
            let nonce = URL_SAFE_NO_PAD
                .decode(nonce)
                .map_err(|_| SsoError::internal("SSO store returned an invalid secret"))?;
            let nonce = <[u8; 12]>::try_from(nonce)
                .map_err(|_| SsoError::internal("SSO store returned an invalid secret"))?;
            Ok(Some(EncryptedSsoSecret { ciphertext, nonce }))
        }
        _ => Err(SsoError::internal(
            "SSO store returned an incomplete secret",
        )),
    }
}

fn connection_from_row<DB>(row: &DB::Row) -> SsoResult<SsoConnectionRecord>
where
    DB: SqlxDatabase,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let scopes: String = row.try_get(8).map_err(|_| store_error())?;
    let scopes: Vec<String> = serde_json::from_str(&scopes).map_err(|_| store_error())?;
    let domains: String = row.try_get(9).map_err(|_| store_error())?;
    let domains: Vec<String> = serde_json::from_str(&domains).map_err(|_| store_error())?;
    let auto_join: i64 = row.try_get(10).map_err(|_| store_error())?;
    let role: String = row.try_get(11).map_err(|_| store_error())?;
    let role = Role::parse(&role).ok_or_else(store_error)?;
    let enabled: i64 = row.try_get(12).map_err(|_| store_error())?;
    let client_secret = decode_secret(
        row.try_get(5).map_err(|_| store_error())?,
        row.try_get(6).map_err(|_| store_error())?,
    )?;
    Ok(SsoConnectionRecord {
        client_secret: client_secret.clone(),
        connection: SsoConnection {
            id: row.try_get(0).map_err(|_| store_error())?,
            organization_id: row.try_get(1).map_err(|_| store_error())?,
            display_name: row.try_get(2).map_err(|_| store_error())?,
            issuer_url: row.try_get(3).map_err(|_| store_error())?,
            client_id: row.try_get(4).map_err(|_| store_error())?,
            redirect_uri: row.try_get(7).map_err(|_| store_error())?,
            scopes,
            allowed_email_domains: domains,
            auto_join: auto_join != 0,
            default_role: role,
            enabled: enabled != 0,
            has_client_secret: client_secret.is_some(),
            created_at: as_u64(row.try_get(13).map_err(|_| store_error())?),
            updated_at: as_u64(row.try_get(14).map_err(|_| store_error())?),
        },
    })
}

fn pending_from_row<DB>(row: &DB::Row) -> SsoResult<PendingSsoLogin>
where
    DB: SqlxDatabase,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let ciphertext: String = row.try_get(2).map_err(|_| store_error())?;
    let nonce: String = row.try_get(3).map_err(|_| store_error())?;
    let sealed = decode_secret(Some(ciphertext), Some(nonce))?
        .ok_or_else(|| SsoError::internal("SSO pending secret is missing"))?;
    Ok(PendingSsoLogin {
        connection_id: row.try_get(0).map_err(|_| store_error())?,
        organization_id: row.try_get(1).map_err(|_| store_error())?,
        sealed,
        created_at: as_u64(row.try_get(4).map_err(|_| store_error())?),
        expires_at: as_u64(row.try_get(5).map_err(|_| store_error())?),
    })
}

impl<DB> SsoConnectionStore for SqlxSsoStore<DB>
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
    <DB as SqlxDatabase>::QueryResult: SqlxRowsAffected,
{
    fn create_connection<'a>(&'a self, record: SsoConnectionRecord) -> SsoStoreFuture<'a, ()> {
        Box::pin(async move {
            let config_key = connection_config_key(
                &record.connection.organization_id,
                &record.connection.issuer_url,
                &record.connection.client_id,
            );
            let scopes =
                serde_json::to_string(&record.connection.scopes).map_err(|_| store_error())?;
            let domains = serde_json::to_string(&record.connection.allowed_email_domains)
                .map_err(|_| store_error())?;
            let (secret_ciphertext, secret_nonce) = encode_secret(record.client_secret.as_ref());
            let sql = query::<DB>(
                "INSERT INTO keldstone_sso_connections \
                 (id, organization_id, display_name, issuer_url, client_id, \
                  client_secret_ciphertext, client_secret_nonce, redirect_uri, scopes, \
                  allowed_email_domains, auto_join, default_role, enabled, created_at, \
                  updated_at, config_key) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(record.connection.id)
                .bind(record.connection.organization_id)
                .bind(record.connection.display_name)
                .bind(record.connection.issuer_url)
                .bind(record.connection.client_id)
                .bind(secret_ciphertext)
                .bind(secret_nonce)
                .bind(record.connection.redirect_uri)
                .bind(scopes)
                .bind(domains)
                .bind(if record.connection.auto_join {
                    1_i64
                } else {
                    0_i64
                })
                .bind(record.connection.default_role.as_str().to_owned())
                .bind(if record.connection.enabled {
                    1_i64
                } else {
                    0_i64
                })
                .bind(as_i64(record.connection.created_at))
                .bind(as_i64(record.connection.updated_at))
                .bind(config_key)
                .execute(&self.pool)
                .await;
            match result {
                Ok(_) => Ok(()),
                Err(error) if is_unique_violation(&error) => {
                    Err(SsoError::conflict("SSO connection already exists"))
                }
                Err(_) => Err(store_error()),
            }
        })
    }

    fn find_connection<'a>(
        &'a self,
        connection_id: &'a str,
    ) -> SsoStoreFuture<'a, Option<SsoConnectionRecord>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {CONNECTION_COLUMNS} FROM keldstone_sso_connections WHERE id = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(connection_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| store_error())?;
            row.map(|row| connection_from_row::<DB>(&row)).transpose()
        })
    }

    fn list_connections<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> SsoStoreFuture<'a, Vec<SsoConnectionRecord>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {CONNECTION_COLUMNS} FROM keldstone_sso_connections \
                 WHERE organization_id = ? ORDER BY created_at ASC, id ASC"
            ));
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_all(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let mut records = rows
                .iter()
                .map(|row| connection_from_row::<DB>(row))
                .collect::<SsoResult<Vec<_>>>()?;
            sort_records(&mut records);
            Ok(records)
        })
    }

    fn list_enabled_connections<'a>(&'a self) -> SsoStoreFuture<'a, Vec<SsoConnectionRecord>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {CONNECTION_COLUMNS} FROM keldstone_sso_connections \
                 WHERE enabled = 1 ORDER BY created_at ASC, id ASC"
            ));
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .fetch_all(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let mut records = rows
                .iter()
                .map(|row| connection_from_row::<DB>(row))
                .collect::<SsoResult<Vec<_>>>()?;
            sort_records(&mut records);
            Ok(records)
        })
    }

    fn update_connection<'a>(&'a self, record: SsoConnectionRecord) -> SsoStoreFuture<'a, bool> {
        Box::pin(async move {
            let config_key = connection_config_key(
                &record.connection.organization_id,
                &record.connection.issuer_url,
                &record.connection.client_id,
            );
            let scopes =
                serde_json::to_string(&record.connection.scopes).map_err(|_| store_error())?;
            let domains = serde_json::to_string(&record.connection.allowed_email_domains)
                .map_err(|_| store_error())?;
            let (secret_ciphertext, secret_nonce) = encode_secret(record.client_secret.as_ref());
            let sql = query::<DB>(
                "UPDATE keldstone_sso_connections SET display_name = ?, issuer_url = ?, \
                 client_id = ?, client_secret_ciphertext = ?, client_secret_nonce = ?, \
                 redirect_uri = ?, scopes = ?, allowed_email_domains = ?, auto_join = ?, \
                 default_role = ?, enabled = ?, updated_at = ?, config_key = ? \
                 WHERE id = ? AND organization_id = ?",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(record.connection.display_name)
                .bind(record.connection.issuer_url)
                .bind(record.connection.client_id)
                .bind(secret_ciphertext)
                .bind(secret_nonce)
                .bind(record.connection.redirect_uri)
                .bind(scopes)
                .bind(domains)
                .bind(if record.connection.auto_join {
                    1_i64
                } else {
                    0_i64
                })
                .bind(record.connection.default_role.as_str().to_owned())
                .bind(if record.connection.enabled {
                    1_i64
                } else {
                    0_i64
                })
                .bind(as_i64(record.connection.updated_at))
                .bind(config_key)
                .bind(record.connection.id)
                .bind(record.connection.organization_id)
                .execute(&self.pool)
                .await;
            match result {
                Ok(result) => Ok(result.affected() > 0),
                Err(error) if is_unique_violation(&error) => {
                    Err(SsoError::conflict("SSO connection already exists"))
                }
                Err(_) => Err(store_error()),
            }
        })
    }

    fn delete_connection<'a>(
        &'a self,
        organization_id: &'a str,
        connection_id: &'a str,
    ) -> SsoStoreFuture<'a, bool> {
        Box::pin(async move {
            let sql = query::<DB>(
                "DELETE FROM keldstone_sso_connections WHERE id = ? AND organization_id = ?",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(connection_id.to_owned())
                .bind(organization_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            Ok(result.affected() > 0)
        })
    }
}

impl<DB> SsoPendingStore for SqlxSsoStore<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
    <DB as SqlxDatabase>::QueryResult: SqlxRowsAffected,
{
    fn insert_pending<'a>(
        &'a self,
        state_hash: &'a str,
        pending: PendingSsoLogin,
        now: u64,
    ) -> SsoStoreFuture<'a, ()> {
        Box::pin(async move {
            let delete_sql = query::<DB>("DELETE FROM keldstone_sso_pending WHERE expires_at <= ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(delete_sql.as_str()))
                .bind(as_i64(now))
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let sealed_secret = URL_SAFE_NO_PAD.encode(&pending.sealed.ciphertext);
            let sealed_nonce = URL_SAFE_NO_PAD.encode(pending.sealed.nonce);
            let sql = query::<DB>(
                "INSERT INTO keldstone_sso_pending \
                 (state_hash, connection_id, organization_id, sealed_secret, sealed_nonce, \
                  created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(state_hash.to_owned())
                .bind(pending.connection_id)
                .bind(pending.organization_id)
                .bind(sealed_secret)
                .bind(sealed_nonce)
                .bind(as_i64(pending.created_at))
                .bind(as_i64(pending.expires_at))
                .execute(&self.pool)
                .await;
            match result {
                Ok(_) => Ok(()),
                Err(error) if is_unique_violation(&error) => {
                    Err(SsoError::conflict("SSO login state already exists"))
                }
                Err(_) => Err(store_error()),
            }
        })
    }

    fn consume_pending<'a>(
        &'a self,
        state_hash: &'a str,
        now: u64,
    ) -> SsoStoreFuture<'a, Option<PendingSsoLogin>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT connection_id, organization_id, sealed_secret, sealed_nonce, \
                 created_at, expires_at FROM keldstone_sso_pending WHERE state_hash = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(state_hash.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let Some(row) = row else {
                return Ok(None);
            };
            let pending = pending_from_row::<DB>(&row)?;
            let delete_sql = query::<DB>("DELETE FROM keldstone_sso_pending WHERE state_hash = ?");
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(delete_sql.as_str()))
                .bind(state_hash.to_owned())
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            if pending.expires_at > now && result.affected() == 1 {
                Ok(Some(pending))
            } else {
                Ok(None)
            }
        })
    }
}
