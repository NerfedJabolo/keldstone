//! Fixed-schema SQLx storage for SAML connections, pending logins, and replay
//! entries.
//!
//! The optional `sqlite`, `postgres`, and `mysql` features enable the matching
//! SQLx driver and setup helpers. Pending rows store only the SHA-256 digest of
//! the RelayState token. Connections store the validated IdP metadata XML;
//! MySQL uses `LONGTEXT` for that column so the full 4 MiB metadata bound is
//! representable.

use keldstone_orgs::Role;
use sqlx::{Database as SqlxDatabase, Pool, Row};

use crate::error::{SamlError, SamlResult};
use crate::limits::{MAX_ASSERTION_ID_LEN, MAX_METADATA_BYTES, MAX_REQUEST_ID_LEN};
use crate::model::{PendingSamlLogin, SamlConnection, SamlConnectionRecord};
use crate::store::{
    SamlConnectionStore, SamlPendingStore, SamlReplayStore, SamlStoreFuture, sort_records,
};

const CONNECTION_COLUMNS: &str = "id, organization_id, display_name, idp_entity_id, \
idp_sso_url, sp_entity_id, acs_url, allowed_email_domains, auto_join, default_role, \
email_attribute, name_id_format, enabled, created_at, updated_at, idp_metadata_xml";

const PENDING_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_saml_pending (\
state_hash VARCHAR(64) PRIMARY KEY NOT NULL, \
connection_id VARCHAR(64) NOT NULL, \
organization_id VARCHAR(64) NOT NULL, \
request_id VARCHAR(256) NOT NULL, \
created_at BIGINT NOT NULL, \
expires_at BIGINT NOT NULL)";

const REPLAY_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_saml_replay (\
assertion_id VARCHAR(256) PRIMARY KEY NOT NULL, \
expires_at BIGINT NOT NULL)";

const CONNECTIONS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_saml_connections (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
organization_id VARCHAR(64) NOT NULL, \
display_name VARCHAR(128) NOT NULL, \
idp_entity_id VARCHAR(1024) NOT NULL, \
idp_sso_url VARCHAR(512) NOT NULL, \
sp_entity_id VARCHAR(1024) NOT NULL, \
acs_url VARCHAR(512) NOT NULL, \
allowed_email_domains TEXT NOT NULL, \
auto_join BIGINT NOT NULL, \
default_role VARCHAR(16) NOT NULL, \
email_attribute VARCHAR(128) NOT NULL, \
name_id_format VARCHAR(256), \
enabled BIGINT NOT NULL, \
created_at BIGINT NOT NULL, \
updated_at BIGINT NOT NULL, \
idp_metadata_xml TEXT NOT NULL)";

const CONNECTIONS_MYSQL_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_saml_connections (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
organization_id VARCHAR(64) NOT NULL, \
display_name VARCHAR(128) NOT NULL, \
idp_entity_id VARCHAR(1024) NOT NULL, \
idp_sso_url VARCHAR(512) NOT NULL, \
sp_entity_id VARCHAR(1024) NOT NULL, \
acs_url VARCHAR(512) NOT NULL, \
allowed_email_domains TEXT NOT NULL, \
auto_join BIGINT NOT NULL, \
default_role VARCHAR(16) NOT NULL, \
email_attribute VARCHAR(128) NOT NULL, \
name_id_format VARCHAR(256), \
enabled BIGINT NOT NULL, \
created_at BIGINT NOT NULL, \
updated_at BIGINT NOT NULL, \
idp_metadata_xml LONGTEXT NOT NULL)";

/// Fixed SAML table DDL in creation order.
///
/// This variant uses `TEXT` for the IdP metadata column and applies to SQLite
/// and PostgreSQL. MySQL uses [`SAML_SCHEMA_MYSQL_SQL`].
pub const SAML_SCHEMA_SQL: &[&str] = &[CONNECTIONS_DDL, PENDING_DDL, REPLAY_DDL];

/// Fixed SAML table DDL for MySQL.
///
/// MySQL uses `LONGTEXT` so the full validated IdP metadata bound is
/// representable.
pub const SAML_SCHEMA_MYSQL_SQL: &[&str] = &[CONNECTIONS_MYSQL_DDL, PENDING_DDL, REPLAY_DDL];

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

/// Create the fixed SAML tables for any supported SQLx database.
///
/// The schema contains `keldstone_saml_connections`,
/// `keldstone_saml_pending`, and `keldstone_saml_replay`. The table setup is
/// safe to repeat; existing rows are never modified.
pub async fn setup<DB>(pool: &Pool<DB>) -> SamlResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    let ddl = if DB::NAME == "MySQL" {
        SAML_SCHEMA_MYSQL_SQL
    } else {
        SAML_SCHEMA_SQL
    };
    for statement in ddl {
        sqlx::query::<DB>(sqlx::AssertSqlSafe(*statement))
            .execute(pool)
            .await
            .map_err(|_| store_error())?;
    }
    Ok(())
}

/// Create the SAML tables on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_sqlite(pool: &sqlx::SqlitePool) -> SamlResult<()> {
    setup(pool).await
}

/// Create the SAML tables on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_postgres(pool: &sqlx::PgPool) -> SamlResult<()> {
    setup(pool).await
}

/// Create the SAML tables on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_mysql(pool: &sqlx::MySqlPool) -> SamlResult<()> {
    setup(pool).await
}

/// A fixed-schema SQLx implementation of the SAML stores.
///
/// Pending records are consumed by a conditional delete, so only one concurrent
/// ACS request can consume a RelayState value. Replay insertion relies on the
/// assertion-id primary key, so concurrent callbacks can record a given
/// assertion at most once.
pub struct SqlxSamlStore<DB: SqlxDatabase> {
    pool: Pool<DB>,
}

impl<DB: SqlxDatabase> Clone for SqlxSamlStore<DB> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB: SqlxDatabase> SqlxSamlStore<DB> {
    /// Wrap an application-owned SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Alias for [`SqlxSamlStore::new`].
    pub fn from_pool(pool: Pool<DB>) -> Self {
        Self::new(pool)
    }

    /// Borrow the pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }
}

fn store_error() -> SamlError {
    SamlError::internal("SAML store operation failed")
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

fn validate_metadata(record: &SamlConnectionRecord) -> SamlResult<()> {
    if record.idp_metadata_xml.len() > MAX_METADATA_BYTES {
        return Err(SamlError::invalid_input("IdP metadata is too large"));
    }
    Ok(())
}

fn validate_request_id(request_id: &str) -> SamlResult<()> {
    if request_id.is_empty() || request_id.len() > MAX_REQUEST_ID_LEN {
        return Err(SamlError::invalid_input(
            "SAML pending request id is invalid",
        ));
    }
    Ok(())
}

fn validate_assertion_id(assertion_id: &str) -> SamlResult<()> {
    if assertion_id.is_empty()
        || assertion_id.len() > MAX_ASSERTION_ID_LEN
        || assertion_id.chars().any(char::is_control)
    {
        return Err(SamlError::invalid_input("SAML assertion id is invalid"));
    }
    Ok(())
}

fn connection_from_row<DB>(row: &DB::Row) -> SamlResult<SamlConnectionRecord>
where
    DB: SqlxDatabase,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let domains: String = row.try_get(7).map_err(|_| store_error())?;
    let domains: Vec<String> = serde_json::from_str(&domains).map_err(|_| store_error())?;
    let auto_join: i64 = row.try_get(8).map_err(|_| store_error())?;
    let role: String = row.try_get(9).map_err(|_| store_error())?;
    let role = Role::parse(&role).ok_or_else(store_error)?;
    let name_id_format: Option<String> = row.try_get(11).map_err(|_| store_error())?;
    let enabled: i64 = row.try_get(12).map_err(|_| store_error())?;
    Ok(SamlConnectionRecord {
        idp_metadata_xml: row.try_get(15).map_err(|_| store_error())?,
        connection: SamlConnection {
            id: row.try_get(0).map_err(|_| store_error())?,
            organization_id: row.try_get(1).map_err(|_| store_error())?,
            display_name: row.try_get(2).map_err(|_| store_error())?,
            idp_entity_id: row.try_get(3).map_err(|_| store_error())?,
            idp_sso_url: row.try_get(4).map_err(|_| store_error())?,
            sp_entity_id: row.try_get(5).map_err(|_| store_error())?,
            acs_url: row.try_get(6).map_err(|_| store_error())?,
            allowed_email_domains: domains,
            auto_join: auto_join != 0,
            default_role: role,
            email_attribute: row.try_get(10).map_err(|_| store_error())?,
            name_id_format,
            enabled: enabled != 0,
            created_at: as_u64(row.try_get(13).map_err(|_| store_error())?),
            updated_at: as_u64(row.try_get(14).map_err(|_| store_error())?),
        },
    })
}

fn pending_from_row<DB>(row: &DB::Row) -> SamlResult<PendingSamlLogin>
where
    DB: SqlxDatabase,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    Ok(PendingSamlLogin {
        connection_id: row.try_get(0).map_err(|_| store_error())?,
        organization_id: row.try_get(1).map_err(|_| store_error())?,
        request_id: row.try_get(2).map_err(|_| store_error())?,
        created_at: as_u64(row.try_get(3).map_err(|_| store_error())?),
        expires_at: as_u64(row.try_get(4).map_err(|_| store_error())?),
    })
}

impl<DB> SamlConnectionStore for SqlxSamlStore<DB>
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
    fn create_connection<'a>(&'a self, record: SamlConnectionRecord) -> SamlStoreFuture<'a, ()> {
        Box::pin(async move {
            validate_metadata(&record)?;
            let domains = serde_json::to_string(&record.connection.allowed_email_domains)
                .map_err(|_| store_error())?;
            let sql = query::<DB>(
                "INSERT INTO keldstone_saml_connections \
                 (id, organization_id, display_name, idp_entity_id, idp_sso_url, \
                  sp_entity_id, acs_url, allowed_email_domains, auto_join, default_role, \
                  email_attribute, name_id_format, enabled, created_at, updated_at, \
                  idp_metadata_xml) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(record.connection.id)
                .bind(record.connection.organization_id)
                .bind(record.connection.display_name)
                .bind(record.connection.idp_entity_id)
                .bind(record.connection.idp_sso_url)
                .bind(record.connection.sp_entity_id)
                .bind(record.connection.acs_url)
                .bind(domains)
                .bind(if record.connection.auto_join {
                    1_i64
                } else {
                    0_i64
                })
                .bind(record.connection.default_role.as_str().to_owned())
                .bind(record.connection.email_attribute)
                .bind(record.connection.name_id_format)
                .bind(if record.connection.enabled {
                    1_i64
                } else {
                    0_i64
                })
                .bind(as_i64(record.connection.created_at))
                .bind(as_i64(record.connection.updated_at))
                .bind(record.idp_metadata_xml)
                .execute(&self.pool)
                .await;
            match result {
                Ok(_) => Ok(()),
                Err(error) if is_unique_violation(&error) => {
                    Err(SamlError::conflict("SAML connection already exists"))
                }
                Err(_) => Err(store_error()),
            }
        })
    }

    fn find_connection<'a>(
        &'a self,
        connection_id: &'a str,
    ) -> SamlStoreFuture<'a, Option<SamlConnectionRecord>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {CONNECTION_COLUMNS} FROM keldstone_saml_connections WHERE id = ?"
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
    ) -> SamlStoreFuture<'a, Vec<SamlConnectionRecord>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {CONNECTION_COLUMNS} FROM keldstone_saml_connections \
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
                .collect::<SamlResult<Vec<_>>>()?;
            sort_records(&mut records);
            Ok(records)
        })
    }

    fn update_connection<'a>(&'a self, record: SamlConnectionRecord) -> SamlStoreFuture<'a, bool> {
        Box::pin(async move {
            validate_metadata(&record)?;
            let domains = serde_json::to_string(&record.connection.allowed_email_domains)
                .map_err(|_| store_error())?;
            let sql = query::<DB>(
                "UPDATE keldstone_saml_connections SET display_name = ?, idp_entity_id = ?, \
                 idp_sso_url = ?, sp_entity_id = ?, acs_url = ?, allowed_email_domains = ?, \
                 auto_join = ?, default_role = ?, email_attribute = ?, name_id_format = ?, \
                 enabled = ?, updated_at = ?, idp_metadata_xml = ? \
                 WHERE id = ? AND organization_id = ?",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(record.connection.display_name)
                .bind(record.connection.idp_entity_id)
                .bind(record.connection.idp_sso_url)
                .bind(record.connection.sp_entity_id)
                .bind(record.connection.acs_url)
                .bind(domains)
                .bind(if record.connection.auto_join {
                    1_i64
                } else {
                    0_i64
                })
                .bind(record.connection.default_role.as_str().to_owned())
                .bind(record.connection.email_attribute)
                .bind(record.connection.name_id_format)
                .bind(if record.connection.enabled {
                    1_i64
                } else {
                    0_i64
                })
                .bind(as_i64(record.connection.updated_at))
                .bind(record.idp_metadata_xml)
                .bind(record.connection.id)
                .bind(record.connection.organization_id)
                .execute(&self.pool)
                .await;
            match result {
                Ok(result) => Ok(result.affected() > 0),
                Err(error) if is_unique_violation(&error) => {
                    Err(SamlError::conflict("SAML connection already exists"))
                }
                Err(_) => Err(store_error()),
            }
        })
    }

    fn delete_connection<'a>(
        &'a self,
        organization_id: &'a str,
        connection_id: &'a str,
    ) -> SamlStoreFuture<'a, bool> {
        Box::pin(async move {
            let sql = query::<DB>(
                "DELETE FROM keldstone_saml_connections WHERE id = ? AND organization_id = ?",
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

impl<DB> SamlPendingStore for SqlxSamlStore<DB>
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
        pending: PendingSamlLogin,
        now: u64,
    ) -> SamlStoreFuture<'a, ()> {
        Box::pin(async move {
            validate_request_id(&pending.request_id)?;
            let delete_sql =
                query::<DB>("DELETE FROM keldstone_saml_pending WHERE expires_at <= ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(delete_sql.as_str()))
                .bind(as_i64(now))
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let sql = query::<DB>(
                "INSERT INTO keldstone_saml_pending \
                 (state_hash, connection_id, organization_id, request_id, created_at, \
                  expires_at) VALUES (?, ?, ?, ?, ?, ?)",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(state_hash.to_owned())
                .bind(pending.connection_id)
                .bind(pending.organization_id)
                .bind(pending.request_id)
                .bind(as_i64(pending.created_at))
                .bind(as_i64(pending.expires_at))
                .execute(&self.pool)
                .await;
            match result {
                Ok(_) => Ok(()),
                Err(error) if is_unique_violation(&error) => {
                    Err(SamlError::conflict("SAML login state already exists"))
                }
                Err(_) => Err(store_error()),
            }
        })
    }

    fn consume_pending<'a>(
        &'a self,
        state_hash: &'a str,
        now: u64,
    ) -> SamlStoreFuture<'a, Option<PendingSamlLogin>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT connection_id, organization_id, request_id, created_at, expires_at \
                 FROM keldstone_saml_pending WHERE state_hash = ?",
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
            let delete_sql = query::<DB>("DELETE FROM keldstone_saml_pending WHERE state_hash = ?");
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

impl<DB> SamlReplayStore for SqlxSamlStore<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
    <DB as SqlxDatabase>::QueryResult: SqlxRowsAffected,
{
    fn record_assertion<'a>(
        &'a self,
        assertion_id: &'a str,
        expires_at: u64,
        now: u64,
    ) -> SamlStoreFuture<'a, bool> {
        Box::pin(async move {
            validate_assertion_id(assertion_id)?;
            let delete_sql = query::<DB>("DELETE FROM keldstone_saml_replay WHERE expires_at <= ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(delete_sql.as_str()))
                .bind(as_i64(now))
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            let sql = query::<DB>(
                "INSERT INTO keldstone_saml_replay (assertion_id, expires_at) VALUES (?, ?)",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(assertion_id.to_owned())
                .bind(as_i64(expires_at))
                .execute(&self.pool)
                .await;
            match result {
                Ok(_) => Ok(true),
                Err(error) if is_unique_violation(&error) => Ok(false),
                Err(_) => Err(store_error()),
            }
        })
    }

    fn cleanup_replay<'a>(&'a self, now: u64) -> SamlStoreFuture<'a, usize> {
        Box::pin(async move {
            let delete_sql = query::<DB>("DELETE FROM keldstone_saml_replay WHERE expires_at <= ?");
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(delete_sql.as_str()))
                .bind(as_i64(now))
                .execute(&self.pool)
                .await
                .map_err(|_| store_error())?;
            Ok(usize::try_from(result.affected()).unwrap_or(usize::MAX))
        })
    }
}
