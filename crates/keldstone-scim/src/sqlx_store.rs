//! Fixed-schema SQLx storage for `keldstone-scim`.
//!
//! The optional `sqlite`, `postgres`, and `mysql` features enable the
//! corresponding SQLx drivers and setup helpers. Only token secret digests are
//! persisted.

use std::collections::HashMap;

use sqlx::{Database as SqlxDatabase, Pool, Row};

use crate::error::{ScimError, ScimResult};
use crate::model::{ScimGroup, ScimProvisioningRole, ScimToken, ScimTokenRecord, ScimUser};
use crate::store::{ScimStore, ScimStoreFuture};

const TOKENS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_scim_tokens (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
organization_id VARCHAR(64) NOT NULL, \
name VARCHAR(128) NOT NULL, \
secret_hash VARCHAR(64) NOT NULL UNIQUE, \
created_by VARCHAR(64) NOT NULL, \
created_at BIGINT NOT NULL, \
rotated_at BIGINT, \
revoked_at BIGINT)";

const USERS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_scim_users (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
organization_id VARCHAR(64) NOT NULL, \
auth_user_id VARCHAR(64) NOT NULL, \
user_name VARCHAR(320) NOT NULL, \
user_name_lower VARCHAR(320) NOT NULL, \
email VARCHAR(320) NOT NULL, \
external_id VARCHAR(255), \
display_name VARCHAR(256), \
formatted_name VARCHAR(256), \
given_name VARCHAR(256), \
family_name VARCHAR(256), \
active BIGINT NOT NULL, \
managed_role VARCHAR(16), \
created_at BIGINT NOT NULL, \
updated_at BIGINT NOT NULL, \
UNIQUE (organization_id, user_name_lower), \
UNIQUE (organization_id, auth_user_id), \
UNIQUE (organization_id, email), \
UNIQUE (organization_id, external_id))";

const GROUPS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_scim_groups (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
organization_id VARCHAR(64) NOT NULL, \
display_name VARCHAR(256) NOT NULL, \
display_name_lower VARCHAR(256) NOT NULL, \
external_id VARCHAR(255), \
created_at BIGINT NOT NULL, \
updated_at BIGINT NOT NULL, \
UNIQUE (organization_id, display_name_lower), \
UNIQUE (organization_id, external_id))";

const GROUP_MEMBERS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_scim_group_members (\
group_id VARCHAR(64) NOT NULL, \
user_id VARCHAR(64) NOT NULL, \
PRIMARY KEY (group_id, user_id))";

/// Fixed SCIM table DDL in creation order.
pub const SCIM_SCHEMA_SQL: &[&str] = &[TOKENS_DDL, USERS_DDL, GROUPS_DDL, GROUP_MEMBERS_DDL];

/// Create the fixed SCIM tables for any supported SQLx database.
///
/// The schema contains `keldstone_scim_tokens`, `keldstone_scim_users`,
/// `keldstone_scim_groups`, and `keldstone_scim_group_members`.
pub async fn setup<DB>(pool: &Pool<DB>) -> ScimResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    for ddl in SCIM_SCHEMA_SQL {
        sqlx::query(*ddl).execute(pool).await.map_err(store_error)?;
    }
    Ok(())
}

/// Create the SCIM tables on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_sqlite(pool: &sqlx::SqlitePool) -> ScimResult<()> {
    setup(pool).await
}

/// Create the SCIM tables on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_postgres(pool: &sqlx::PgPool) -> ScimResult<()> {
    setup(pool).await
}

/// Create the SCIM tables on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_mysql(pool: &sqlx::MySqlPool) -> ScimResult<()> {
    setup(pool).await
}

/// A fixed-schema SQLx implementation of [`ScimStore`].
pub struct SqlxScimStore<DB: SqlxDatabase> {
    pool: Pool<DB>,
}

impl<DB: SqlxDatabase> Clone for SqlxScimStore<DB> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB: SqlxDatabase> SqlxScimStore<DB> {
    /// Wrap an application-owned SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Alias for [`SqlxScimStore::new`].
    pub fn from_pool(pool: Pool<DB>) -> Self {
        Self::new(pool)
    }

    /// Borrow the pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }
}

trait RowsAffected {
    fn affected(&self) -> u64;
}

#[cfg(feature = "sqlite")]
impl RowsAffected for sqlx::sqlite::SqliteQueryResult {
    fn affected(&self) -> u64 {
        self.rows_affected()
    }
}

#[cfg(feature = "postgres")]
impl RowsAffected for sqlx::postgres::PgQueryResult {
    fn affected(&self) -> u64 {
        self.rows_affected()
    }
}

#[cfg(feature = "mysql")]
impl RowsAffected for sqlx::mysql::MySqlQueryResult {
    fn affected(&self) -> u64 {
        self.rows_affected()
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

fn store_error(_error: sqlx::Error) -> ScimError {
    ScimError::internal()
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|database| database.is_unique_violation())
}

fn unique_or_internal(error: sqlx::Error, detail: &'static str) -> ScimError {
    if is_unique_violation(&error) {
        ScimError::uniqueness(detail)
    } else {
        store_error(error)
    }
}

fn as_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn as_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

fn normalize_members(members: &mut Vec<String>) {
    members.sort();
    members.dedup();
}

fn role_from_text(value: &str) -> ScimResult<ScimProvisioningRole> {
    match value {
        "admin" => Ok(ScimProvisioningRole::Admin),
        "member" => Ok(ScimProvisioningRole::Member),
        _ => Err(ScimError::internal()),
    }
}

const TOKEN_COLUMNS: &str =
    "id, organization_id, name, secret_hash, created_by, created_at, rotated_at, revoked_at";
const USER_COLUMNS: &str = "id, organization_id, auth_user_id, user_name, email, external_id, \
display_name, formatted_name, given_name, family_name, active, managed_role, created_at, updated_at";
const GROUP_COLUMNS: &str =
    "id, organization_id, display_name, external_id, created_at, updated_at";

fn token_record_from_row<DB: SqlxDatabase>(row: &DB::Row) -> ScimResult<ScimTokenRecord>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    Ok(ScimTokenRecord {
        token: ScimToken {
            id: row.try_get(0).map_err(store_error)?,
            organization_id: row.try_get(1).map_err(store_error)?,
            name: row.try_get(2).map_err(store_error)?,
            created_by: row.try_get(4).map_err(store_error)?,
            created_at: as_u64(row.try_get(5).map_err(store_error)?),
            rotated_at: row
                .try_get::<Option<i64>, _>(6)
                .map_err(store_error)?
                .map(as_u64),
            revoked_at: row
                .try_get::<Option<i64>, _>(7)
                .map_err(store_error)?
                .map(as_u64),
        },
        secret_hash: row.try_get(3).map_err(store_error)?,
    })
}

fn user_from_row<DB: SqlxDatabase>(row: &DB::Row) -> ScimResult<ScimUser>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let managed_role: Option<String> = row.try_get(11).map_err(store_error)?;
    let managed_role = managed_role.as_deref().map(role_from_text).transpose()?;
    Ok(ScimUser {
        id: row.try_get(0).map_err(store_error)?,
        organization_id: row.try_get(1).map_err(store_error)?,
        auth_user_id: row.try_get(2).map_err(store_error)?,
        user_name: row.try_get(3).map_err(store_error)?,
        email: row.try_get(4).map_err(store_error)?,
        external_id: row.try_get(5).map_err(store_error)?,
        display_name: row.try_get(6).map_err(store_error)?,
        formatted_name: row.try_get(7).map_err(store_error)?,
        given_name: row.try_get(8).map_err(store_error)?,
        family_name: row.try_get(9).map_err(store_error)?,
        active: row.try_get::<i64, _>(10).map_err(store_error)? != 0,
        managed_role,
        created_at: as_u64(row.try_get(12).map_err(store_error)?),
        updated_at: as_u64(row.try_get(13).map_err(store_error)?),
    })
}

fn group_from_row<DB: SqlxDatabase>(row: &DB::Row) -> ScimResult<ScimGroup>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    Ok(ScimGroup {
        id: row.try_get(0).map_err(store_error)?,
        organization_id: row.try_get(1).map_err(store_error)?,
        display_name: row.try_get(2).map_err(store_error)?,
        external_id: row.try_get(3).map_err(store_error)?,
        members: Vec::new(),
        created_at: as_u64(row.try_get(4).map_err(store_error)?),
        updated_at: as_u64(row.try_get(5).map_err(store_error)?),
    })
}

impl<DB> ScimStore for SqlxScimStore<DB>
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
    fn create_token<'a>(&'a self, record: ScimTokenRecord) -> ScimStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "INSERT INTO keldstone_scim_tokens \
                 (id, organization_id, name, secret_hash, created_by, created_at, rotated_at, revoked_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(record.token.id)
                .bind(record.token.organization_id)
                .bind(record.token.name)
                .bind(record.secret_hash)
                .bind(record.token.created_by)
                .bind(as_i64(record.token.created_at))
                .bind(record.token.rotated_at.map(as_i64))
                .bind(record.token.revoked_at.map(as_i64))
                .execute(&self.pool)
                .await
                .map_err(|error| unique_or_internal(error, "SCIM token already exists"))?;
            Ok(())
        })
    }

    fn find_token<'a>(&'a self, token_id: &'a str) -> ScimStoreFuture<'a, Option<ScimTokenRecord>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {TOKEN_COLUMNS} FROM keldstone_scim_tokens WHERE id = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(token_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| token_record_from_row::<DB>(&row)).transpose()
        })
    }

    fn list_tokens<'a>(&'a self, organization_id: &'a str) -> ScimStoreFuture<'a, Vec<ScimToken>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {TOKEN_COLUMNS} FROM keldstone_scim_tokens \
                 WHERE organization_id = ? ORDER BY created_at, id"
            ));
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)?;
            rows.iter()
                .map(|row| token_record_from_row::<DB>(row).map(|record| record.token))
                .collect()
        })
    }

    fn revoke_token<'a>(
        &'a self,
        organization_id: &'a str,
        token_id: &'a str,
        revoked_at: u64,
    ) -> ScimStoreFuture<'a, bool> {
        Box::pin(async move {
            let sql = query::<DB>(
                "UPDATE keldstone_scim_tokens SET revoked_at = COALESCE(revoked_at, ?) \
                 WHERE id = ? AND organization_id = ?",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(as_i64(revoked_at))
                .bind(token_id.to_owned())
                .bind(organization_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            let sql = query::<DB>(
                "SELECT id FROM keldstone_scim_tokens WHERE id = ? AND organization_id = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(token_id.to_owned())
                .bind(organization_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(row.is_some())
        })
    }

    fn rotate_token<'a>(
        &'a self,
        organization_id: &'a str,
        token_id: &'a str,
        secret_hash: &'a str,
        rotated_at: u64,
    ) -> ScimStoreFuture<'a, Option<ScimToken>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "UPDATE keldstone_scim_tokens SET secret_hash = ?, rotated_at = ? \
                 WHERE id = ? AND organization_id = ? AND revoked_at IS NULL",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(secret_hash.to_owned())
                .bind(as_i64(rotated_at))
                .bind(token_id.to_owned())
                .bind(organization_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(|error| unique_or_internal(error, "SCIM token secret already exists"))?;
            if result.affected() == 0 {
                return Ok(None);
            }
            let sql = query::<DB>(&format!(
                "SELECT {TOKEN_COLUMNS} FROM keldstone_scim_tokens WHERE id = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(token_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| token_record_from_row::<DB>(&row).map(|record| record.token))
                .transpose()
        })
    }

    fn create_user<'a>(&'a self, user: ScimUser) -> ScimStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "INSERT INTO keldstone_scim_users \
                 (id, organization_id, auth_user_id, user_name, user_name_lower, email, \
                  external_id, display_name, formatted_name, given_name, family_name, active, \
                  managed_role, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user.id)
                .bind(user.organization_id)
                .bind(user.auth_user_id)
                .bind(user.user_name.clone())
                .bind(user.user_name.to_ascii_lowercase())
                .bind(user.email.to_ascii_lowercase())
                .bind(user.external_id)
                .bind(user.display_name)
                .bind(user.formatted_name)
                .bind(user.given_name)
                .bind(user.family_name)
                .bind(if user.active { 1_i64 } else { 0_i64 })
                .bind(user.managed_role.map(|role| role.as_str().to_owned()))
                .bind(as_i64(user.created_at))
                .bind(as_i64(user.updated_at))
                .execute(&self.pool)
                .await
                .map_err(|error| {
                    unique_or_internal(
                        error,
                        "userName, email, externalId, or auth user already exists",
                    )
                })?;
            Ok(())
        })
    }

    fn find_user<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {USER_COLUMNS} FROM keldstone_scim_users \
                 WHERE id = ? AND organization_id = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user_id.to_owned())
                .bind(organization_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| user_from_row::<DB>(&row)).transpose()
        })
    }

    fn find_user_by_auth_id<'a>(
        &'a self,
        organization_id: &'a str,
        auth_user_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {USER_COLUMNS} FROM keldstone_scim_users \
                 WHERE organization_id = ? AND auth_user_id = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .bind(auth_user_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| user_from_row::<DB>(&row)).transpose()
        })
    }

    fn find_user_by_email<'a>(
        &'a self,
        organization_id: &'a str,
        email: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {USER_COLUMNS} FROM keldstone_scim_users \
                 WHERE organization_id = ? AND email = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .bind(email.to_ascii_lowercase())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| user_from_row::<DB>(&row)).transpose()
        })
    }

    fn find_user_by_user_name<'a>(
        &'a self,
        organization_id: &'a str,
        user_name: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {USER_COLUMNS} FROM keldstone_scim_users \
                 WHERE organization_id = ? AND user_name_lower = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .bind(user_name.to_ascii_lowercase())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| user_from_row::<DB>(&row)).transpose()
        })
    }

    fn find_user_by_external_id<'a>(
        &'a self,
        organization_id: &'a str,
        external_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {USER_COLUMNS} FROM keldstone_scim_users \
                 WHERE organization_id = ? AND external_id = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .bind(external_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| user_from_row::<DB>(&row)).transpose()
        })
    }

    fn list_users<'a>(&'a self, organization_id: &'a str) -> ScimStoreFuture<'a, Vec<ScimUser>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {USER_COLUMNS} FROM keldstone_scim_users \
                 WHERE organization_id = ? ORDER BY created_at, id"
            ));
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)?;
            rows.iter().map(|row| user_from_row::<DB>(row)).collect()
        })
    }

    fn update_user<'a>(&'a self, user: ScimUser) -> ScimStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "UPDATE keldstone_scim_users SET \
                 auth_user_id = ?, user_name = ?, user_name_lower = ?, email = ?, external_id = ?, \
                 display_name = ?, formatted_name = ?, given_name = ?, family_name = ?, active = ?, \
                 managed_role = ?, updated_at = ? \
                 WHERE id = ? AND organization_id = ?",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user.auth_user_id)
                .bind(user.user_name.clone())
                .bind(user.user_name.to_ascii_lowercase())
                .bind(user.email.to_ascii_lowercase())
                .bind(user.external_id)
                .bind(user.display_name)
                .bind(user.formatted_name)
                .bind(user.given_name)
                .bind(user.family_name)
                .bind(if user.active { 1_i64 } else { 0_i64 })
                .bind(user.managed_role.map(|role| role.as_str().to_owned()))
                .bind(as_i64(user.updated_at))
                .bind(user.id.clone())
                .bind(user.organization_id.clone())
                .execute(&self.pool)
                .await
                .map_err(|error| {
                    unique_or_internal(
                        error,
                        "userName, email, externalId, or auth user already exists",
                    )
                })?;
            let sql = query::<DB>(
                "SELECT id FROM keldstone_scim_users WHERE id = ? AND organization_id = ?",
            );
            let exists = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user.id)
                .bind(user.organization_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            if exists.is_none() {
                return Err(ScimError::not_found("SCIM user not found"));
            }
            Ok(())
        })
    }

    fn delete_user<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> ScimStoreFuture<'a, bool> {
        Box::pin(async move {
            let sql = query::<DB>(
                "DELETE FROM keldstone_scim_users WHERE id = ? AND organization_id = ?",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user_id.to_owned())
                .bind(organization_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(result.affected() > 0)
        })
    }

    fn create_group<'a>(&'a self, mut group: ScimGroup) -> ScimStoreFuture<'a, ()> {
        Box::pin(async move {
            normalize_members(&mut group.members);
            let mut transaction = self.pool.begin().await.map_err(store_error)?;
            let sql = query::<DB>(
                "INSERT INTO keldstone_scim_groups \
                 (id, organization_id, display_name, display_name_lower, external_id, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
            );
            let inserted = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(group.id.clone())
                .bind(group.organization_id.clone())
                .bind(group.display_name.clone())
                .bind(group.display_name.to_ascii_lowercase())
                .bind(group.external_id.clone())
                .bind(as_i64(group.created_at))
                .bind(as_i64(group.updated_at))
                .execute(&mut *transaction)
                .await;
            if let Err(error) = inserted {
                let _ = transaction.rollback().await;
                return Err(unique_or_internal(
                    error,
                    "group displayName or externalId already exists",
                ));
            }
            for member in &group.members {
                let sql = query::<DB>(
                    "INSERT INTO keldstone_scim_group_members (group_id, user_id) VALUES (?, ?)",
                );
                if let Err(error) = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(group.id.clone())
                    .bind(member.clone())
                    .execute(&mut *transaction)
                    .await
                {
                    let _ = transaction.rollback().await;
                    return Err(unique_or_internal(error, "group member already exists"));
                }
            }
            transaction.commit().await.map_err(store_error)?;
            Ok(())
        })
    }

    fn find_group<'a>(
        &'a self,
        organization_id: &'a str,
        group_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimGroup>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {GROUP_COLUMNS} FROM keldstone_scim_groups \
                 WHERE id = ? AND organization_id = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(group_id.to_owned())
                .bind(organization_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            let Some(row) = row else {
                return Ok(None);
            };
            let mut group = group_from_row::<DB>(&row)?;
            let sql = query::<DB>(
                "SELECT user_id FROM keldstone_scim_group_members \
                 WHERE group_id = ? ORDER BY user_id",
            );
            group.members = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(group.id.clone())
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)?
                .iter()
                .map(|row| row.try_get(0).map_err(store_error))
                .collect::<ScimResult<Vec<String>>>()?;
            Ok(Some(group))
        })
    }

    fn list_groups<'a>(&'a self, organization_id: &'a str) -> ScimStoreFuture<'a, Vec<ScimGroup>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {GROUP_COLUMNS} FROM keldstone_scim_groups \
                 WHERE organization_id = ? ORDER BY created_at, id"
            ));
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)?;
            let mut groups = rows
                .iter()
                .map(|row| group_from_row::<DB>(row))
                .collect::<ScimResult<Vec<_>>>()?;
            let sql = query::<DB>(
                "SELECT m.group_id, m.user_id FROM keldstone_scim_group_members m \
                 JOIN keldstone_scim_groups g ON g.id = m.group_id \
                 WHERE g.organization_id = ? ORDER BY m.group_id, m.user_id",
            );
            let member_rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)?;
            let mut members: HashMap<String, Vec<String>> = HashMap::new();
            for row in &member_rows {
                let group_id: String = row.try_get(0).map_err(store_error)?;
                let user_id: String = row.try_get(1).map_err(store_error)?;
                members.entry(group_id).or_default().push(user_id);
            }
            for group in &mut groups {
                if let Some(group_members) = members.remove(&group.id) {
                    group.members = group_members;
                }
            }
            Ok(groups)
        })
    }

    fn update_group<'a>(&'a self, mut group: ScimGroup) -> ScimStoreFuture<'a, ()> {
        Box::pin(async move {
            normalize_members(&mut group.members);
            let mut transaction = self.pool.begin().await.map_err(store_error)?;
            let sql = query::<DB>(
                "SELECT id FROM keldstone_scim_groups WHERE id = ? AND organization_id = ?",
            );
            let exists = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(group.id.clone())
                .bind(group.organization_id.clone())
                .fetch_optional(&mut *transaction)
                .await
                .map_err(store_error)?;
            if exists.is_none() {
                let _ = transaction.rollback().await;
                return Err(ScimError::not_found("SCIM group not found"));
            }
            let sql = query::<DB>(
                "UPDATE keldstone_scim_groups SET display_name = ?, display_name_lower = ?, \
                 external_id = ?, updated_at = ? WHERE id = ? AND organization_id = ?",
            );
            if let Err(error) = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(group.display_name.clone())
                .bind(group.display_name.to_ascii_lowercase())
                .bind(group.external_id.clone())
                .bind(as_i64(group.updated_at))
                .bind(group.id.clone())
                .bind(group.organization_id.clone())
                .execute(&mut *transaction)
                .await
            {
                let _ = transaction.rollback().await;
                return Err(unique_or_internal(
                    error,
                    "group displayName or externalId already exists",
                ));
            }
            let sql = query::<DB>("DELETE FROM keldstone_scim_group_members WHERE group_id = ?");
            if let Err(error) = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(group.id.clone())
                .execute(&mut *transaction)
                .await
            {
                let _ = transaction.rollback().await;
                return Err(store_error(error));
            }
            for member in &group.members {
                let sql = query::<DB>(
                    "INSERT INTO keldstone_scim_group_members (group_id, user_id) VALUES (?, ?)",
                );
                if let Err(error) = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(group.id.clone())
                    .bind(member.clone())
                    .execute(&mut *transaction)
                    .await
                {
                    let _ = transaction.rollback().await;
                    return Err(unique_or_internal(error, "group member already exists"));
                }
            }
            transaction.commit().await.map_err(store_error)?;
            Ok(())
        })
    }

    fn delete_group<'a>(
        &'a self,
        organization_id: &'a str,
        group_id: &'a str,
    ) -> ScimStoreFuture<'a, bool> {
        Box::pin(async move {
            let mut transaction = self.pool.begin().await.map_err(store_error)?;
            let sql = query::<DB>(
                "DELETE FROM keldstone_scim_groups WHERE id = ? AND organization_id = ?",
            );
            let deleted = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(group_id.to_owned())
                .bind(organization_id.to_owned())
                .execute(&mut *transaction)
                .await
                .map_err(store_error)?
                .affected()
                > 0;
            if !deleted {
                let _ = transaction.rollback().await;
                return Ok(false);
            }
            let sql = query::<DB>("DELETE FROM keldstone_scim_group_members WHERE group_id = ?");
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(group_id.to_owned())
                .execute(&mut *transaction)
                .await
                .map_err(store_error)?;
            transaction.commit().await.map_err(store_error)?;
            Ok(true)
        })
    }
}
