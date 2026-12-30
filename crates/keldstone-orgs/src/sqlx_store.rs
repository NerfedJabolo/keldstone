//! Fixed-schema SQLx storage for `keldstone-orgs`.
//!
//! The optional `sqlite`, `postgres`, and `mysql` features enable the
//! corresponding SQLx drivers and setup helpers. Only token digests are
//! persisted.

use sqlx::{Database as SqlxDatabase, Pool, Row};

use crate::error::{OrgError, OrgResult};
use crate::model::{
    ActiveOrganization, Invitation, InvitationRecord, Membership, Organization, Role,
};
use crate::store::{OrgStore, OrgStoreFuture, sort_memberships};

const ORGANIZATIONS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_organizations (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
name VARCHAR(128) NOT NULL, \
created_at BIGINT NOT NULL, \
updated_at BIGINT NOT NULL)";

const MEMBERSHIPS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_org_memberships (\
organization_id VARCHAR(64) NOT NULL, \
user_id VARCHAR(64) NOT NULL, \
role VARCHAR(16) NOT NULL, \
created_at BIGINT NOT NULL, \
updated_at BIGINT NOT NULL, \
PRIMARY KEY (organization_id, user_id))";

const INVITATIONS_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_org_invitations (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
organization_id VARCHAR(64) NOT NULL, \
email VARCHAR(320) NOT NULL, \
role VARCHAR(16) NOT NULL, \
token_hash VARCHAR(64) NOT NULL UNIQUE, \
invited_by VARCHAR(64) NOT NULL, \
created_at BIGINT NOT NULL, \
expires_at BIGINT NOT NULL, \
accepted_at BIGINT, \
accepted_by VARCHAR(64), \
revoked_at BIGINT)";

const ACTIVE_DDL: &str = "CREATE TABLE IF NOT EXISTS keldstone_org_active (\
user_id VARCHAR(64) PRIMARY KEY NOT NULL, \
organization_id VARCHAR(64) NOT NULL, \
selected_at BIGINT NOT NULL)";

/// Fixed organization table DDL in creation order.
pub const ORG_SCHEMA_SQL: &[&str] = &[
    ORGANIZATIONS_DDL,
    MEMBERSHIPS_DDL,
    INVITATIONS_DDL,
    ACTIVE_DDL,
];

/// Create the fixed organization tables for any supported SQLx database.
///
/// The schema contains `keldstone_organizations`, `keldstone_org_memberships`,
/// `keldstone_org_invitations`, and `keldstone_org_active`.
pub async fn setup<DB>(pool: &Pool<DB>) -> OrgResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    for ddl in ORG_SCHEMA_SQL {
        sqlx::query(*ddl)
            .execute(pool)
            .await
            .map_err(|_| OrgError::internal("organization schema setup failed"))?;
    }
    Ok(())
}

/// Create the organization tables on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_sqlite(pool: &sqlx::SqlitePool) -> OrgResult<()> {
    setup(pool).await
}

/// Create the organization tables on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_postgres(pool: &sqlx::PgPool) -> OrgResult<()> {
    setup(pool).await
}

/// Create the organization tables on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_mysql(pool: &sqlx::MySqlPool) -> OrgResult<()> {
    setup(pool).await
}

/// A fixed-schema SQLx implementation of [`OrgStore`].
pub struct SqlxOrgStore<DB: SqlxDatabase> {
    pool: Pool<DB>,
}

impl<DB: SqlxDatabase> Clone for SqlxOrgStore<DB> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB: SqlxDatabase> SqlxOrgStore<DB> {
    /// Wrap an application-owned SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Alias for [`SqlxOrgStore::new`].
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

fn store_error(_error: sqlx::Error) -> OrgError {
    OrgError::internal("organization store operation failed")
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|database| database.is_unique_violation())
}

fn is_transaction_conflict(error: &sqlx::Error) -> bool {
    let Some(database) = error.as_database_error() else {
        return false;
    };
    if let Some(code) = database.code() {
        if matches!(code.as_ref(), "40001" | "40P01") {
            return true;
        }
        if let Ok(code) = code.parse::<i32>() {
            let primary = code & 0xff;
            if primary == 5 || primary == 6 {
                return true;
            }
        }
    }
    let message = database.message().to_ascii_lowercase();
    message.contains("deadlock")
        || message.contains("database is locked")
        || message.contains("database table is locked")
        || message.contains("lock wait timeout")
        || message.contains("serialization failure")
}

fn lifecycle_error(error: sqlx::Error) -> OrgError {
    if is_transaction_conflict(&error) {
        OrgError::conflict("organization store was modified concurrently; retry the operation")
    } else {
        store_error(error)
    }
}

fn for_update<DB: SqlxDatabase>() -> &'static str {
    if DB::NAME == "SQLite" {
        ""
    } else {
        " FOR UPDATE"
    }
}

fn as_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn as_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

fn role_from_text<DB: SqlxDatabase>(row: &DB::Row, index: usize) -> OrgResult<Role>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let value: String = row.try_get(index).map_err(store_error)?;
    Role::parse(&value)
        .ok_or_else(|| OrgError::internal("organization store returned an invalid role"))
}

fn organization_from_row<DB: SqlxDatabase>(row: &DB::Row) -> OrgResult<Organization>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    Ok(Organization {
        id: row.try_get(0).map_err(store_error)?,
        name: row.try_get(1).map_err(store_error)?,
        created_at: as_u64(row.try_get(2).map_err(store_error)?),
        updated_at: as_u64(row.try_get(3).map_err(store_error)?),
    })
}

fn membership_from_row<DB: SqlxDatabase>(row: &DB::Row) -> OrgResult<Membership>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    Ok(Membership {
        organization_id: row.try_get(0).map_err(store_error)?,
        user_id: row.try_get(1).map_err(store_error)?,
        role: role_from_text::<DB>(row, 2)?,
        created_at: as_u64(row.try_get(3).map_err(store_error)?),
        updated_at: as_u64(row.try_get(4).map_err(store_error)?),
    })
}

fn invitation_from_row<DB: SqlxDatabase>(row: &DB::Row) -> OrgResult<Invitation>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    Ok(Invitation {
        id: row.try_get(0).map_err(store_error)?,
        organization_id: row.try_get(1).map_err(store_error)?,
        email: row.try_get(2).map_err(store_error)?,
        role: role_from_text::<DB>(row, 3)?,
        invited_by: row.try_get(4).map_err(store_error)?,
        created_at: as_u64(row.try_get(5).map_err(store_error)?),
        expires_at: as_u64(row.try_get(6).map_err(store_error)?),
        accepted_at: row
            .try_get::<Option<i64>, _>(7)
            .map_err(store_error)?
            .map(as_u64),
        accepted_by: row.try_get(8).map_err(store_error)?,
        revoked_at: row
            .try_get::<Option<i64>, _>(9)
            .map_err(store_error)?
            .map(as_u64),
    })
}

fn invitation_record_from_row<DB: SqlxDatabase>(row: &DB::Row) -> OrgResult<InvitationRecord>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    Ok(InvitationRecord {
        invitation: Invitation {
            id: row.try_get(0).map_err(store_error)?,
            organization_id: row.try_get(1).map_err(store_error)?,
            email: row.try_get(2).map_err(store_error)?,
            role: role_from_text::<DB>(row, 3)?,
            invited_by: row.try_get(5).map_err(store_error)?,
            created_at: as_u64(row.try_get(6).map_err(store_error)?),
            expires_at: as_u64(row.try_get(7).map_err(store_error)?),
            accepted_at: row
                .try_get::<Option<i64>, _>(8)
                .map_err(store_error)?
                .map(as_u64),
            accepted_by: row.try_get(9).map_err(store_error)?,
            revoked_at: row
                .try_get::<Option<i64>, _>(10)
                .map_err(store_error)?
                .map(as_u64),
        },
        token_hash: row.try_get(4).map_err(store_error)?,
    })
}

const INVITATION_COLUMNS: &str = "id, organization_id, email, role, invited_by, created_at, \
expires_at, accepted_at, accepted_by, revoked_at";

const INVITATION_RECORD_COLUMNS: &str = "id, organization_id, email, role, token_hash, invited_by, \
created_at, expires_at, accepted_at, accepted_by, revoked_at";

impl<DB> OrgStore for SqlxOrgStore<DB>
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
    fn create_organization<'a>(
        &'a self,
        organization: Organization,
        owner: Membership,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut transaction = self.pool.begin().await.map_err(store_error)?;
            let sql = query::<DB>(
                "INSERT INTO keldstone_organizations (id, name, created_at, updated_at) \
                 VALUES (?, ?, ?, ?)",
            );
            let inserted = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization.id)
                .bind(organization.name)
                .bind(as_i64(organization.created_at))
                .bind(as_i64(organization.updated_at))
                .execute(&mut *transaction)
                .await;
            if let Err(error) = inserted {
                let _ = transaction.rollback().await;
                return Err(store_error(error));
            }
            let sql = query::<DB>(
                "INSERT INTO keldstone_org_memberships \
                 (organization_id, user_id, role, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?)",
            );
            let inserted = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(owner.organization_id)
                .bind(owner.user_id)
                .bind(owner.role.as_str().to_owned())
                .bind(as_i64(owner.created_at))
                .bind(as_i64(owner.updated_at))
                .execute(&mut *transaction)
                .await;
            if let Err(error) = inserted {
                let _ = transaction.rollback().await;
                return Err(if is_unique_violation(&error) {
                    OrgError::conflict("membership already exists")
                } else {
                    store_error(error)
                });
            }
            transaction.commit().await.map_err(store_error)?;
            Ok(())
        })
    }

    fn find_organization<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<Organization>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT id, name, created_at, updated_at \
                 FROM keldstone_organizations WHERE id = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| organization_from_row::<DB>(&row)).transpose()
        })
    }

    fn rename_organization<'a>(
        &'a self,
        organization_id: &'a str,
        name: &'a str,
        updated_at: u64,
    ) -> OrgStoreFuture<'a, Organization> {
        Box::pin(async move {
            let mut transaction = self.pool.begin().await.map_err(lifecycle_error)?;
            let sql = query::<DB>(
                "UPDATE keldstone_organizations SET name = ?, updated_at = ? WHERE id = ?",
            );
            let updated = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(name.to_owned())
                .bind(as_i64(updated_at))
                .bind(organization_id.to_owned())
                .execute(&mut *transaction)
                .await;
            let updated = match updated {
                Ok(updated) => updated,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(lifecycle_error(error));
                }
            };
            if updated.affected() == 0 {
                let _ = transaction.rollback().await;
                return Err(OrgError::not_found("organization not found"));
            }
            let sql = query::<DB>(
                "SELECT id, name, created_at, updated_at \
                 FROM keldstone_organizations WHERE id = ?",
            );
            let row = match sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_optional(&mut *transaction)
                .await
            {
                Ok(row) => row,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(lifecycle_error(error));
                }
            };
            let Some(row) = row else {
                let _ = transaction.rollback().await;
                return Err(OrgError::not_found("organization not found"));
            };
            let organization = match organization_from_row::<DB>(&row) {
                Ok(organization) => organization,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(error);
                }
            };
            transaction.commit().await.map_err(lifecycle_error)?;
            Ok(organization)
        })
    }

    fn list_organizations_for_user<'a>(
        &'a self,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, Vec<Organization>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT o.id, o.name, o.created_at, o.updated_at \
                 FROM keldstone_organizations o \
                 JOIN keldstone_org_memberships m ON m.organization_id = o.id \
                 WHERE m.user_id = ? ORDER BY o.created_at DESC, o.id ASC",
            );
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user_id.to_owned())
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)?;
            rows.iter()
                .map(|row| organization_from_row::<DB>(row))
                .collect()
        })
    }

    fn find_membership<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<Membership>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT organization_id, user_id, role, created_at, updated_at \
                 FROM keldstone_org_memberships \
                 WHERE organization_id = ? AND user_id = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .bind(user_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| membership_from_row::<DB>(&row)).transpose()
        })
    }

    fn list_memberships<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, Vec<Membership>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT organization_id, user_id, role, created_at, updated_at \
                 FROM keldstone_org_memberships WHERE organization_id = ?",
            );
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)?;
            let mut memberships = rows
                .iter()
                .map(|row| membership_from_row::<DB>(row))
                .collect::<OrgResult<Vec<_>>>()?;
            sort_memberships(&mut memberships);
            Ok(memberships)
        })
    }

    fn update_membership_role<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
        role: Role,
        updated_at: u64,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "UPDATE keldstone_org_memberships SET role = ?, updated_at = ? \
                 WHERE organization_id = ? AND user_id = ?",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(role.as_str().to_owned())
                .bind(as_i64(updated_at))
                .bind(organization_id.to_owned())
                .bind(user_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            if result.affected() == 0 {
                return Err(OrgError::not_found("membership not found"));
            }
            Ok(())
        })
    }

    fn remove_membership<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "DELETE FROM keldstone_org_memberships \
                 WHERE organization_id = ? AND user_id = ?",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .bind(user_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            if result.affected() == 0 {
                return Err(OrgError::not_found("membership not found"));
            }
            Ok(())
        })
    }

    fn delete_organization<'a>(
        &'a self,
        organization_id: &'a str,
        owner_id: &'a str,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let lock = for_update::<DB>();
            let mut transaction = self.pool.begin().await.map_err(lifecycle_error)?;
            let sql = query::<DB>(&format!(
                "SELECT id FROM keldstone_organizations WHERE id = ?{lock}"
            ));
            let organization = match sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_optional(&mut *transaction)
                .await
            {
                Ok(row) => row,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(lifecycle_error(error));
                }
            };
            if organization.is_none() {
                let _ = transaction.rollback().await;
                return Err(OrgError::not_found("organization not found"));
            }
            let sql = query::<DB>(&format!(
                "SELECT role FROM keldstone_org_memberships \
                 WHERE organization_id = ? AND user_id = ?{lock}"
            ));
            let membership = match sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .bind(owner_id.to_owned())
                .fetch_optional(&mut *transaction)
                .await
            {
                Ok(row) => row,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(lifecycle_error(error));
                }
            };
            let role = match membership {
                None => {
                    let _ = transaction.rollback().await;
                    return Err(OrgError::forbidden(
                        "only organization owners can delete the organization",
                    ));
                }
                Some(row) => match row.try_get::<String, _>(0) {
                    Ok(role) => role,
                    Err(error) => {
                        let _ = transaction.rollback().await;
                        return Err(lifecycle_error(error));
                    }
                },
            };
            if role != Role::Owner.as_str() {
                let _ = transaction.rollback().await;
                return Err(OrgError::forbidden(
                    "only organization owners can delete the organization",
                ));
            }
            for sql in [
                "DELETE FROM keldstone_org_active WHERE organization_id = ?",
                "DELETE FROM keldstone_org_invitations WHERE organization_id = ?",
                "DELETE FROM keldstone_org_memberships WHERE organization_id = ?",
            ] {
                let sql = query::<DB>(sql);
                if let Err(error) = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(organization_id.to_owned())
                    .execute(&mut *transaction)
                    .await
                {
                    let _ = transaction.rollback().await;
                    return Err(lifecycle_error(error));
                }
            }
            let sql = query::<DB>("DELETE FROM keldstone_organizations WHERE id = ?");
            let deleted = match sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .execute(&mut *transaction)
                .await
            {
                Ok(deleted) => deleted,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(lifecycle_error(error));
                }
            };
            if deleted.affected() == 0 {
                let _ = transaction.rollback().await;
                return Err(OrgError::not_found("organization not found"));
            }
            transaction.commit().await.map_err(lifecycle_error)?;
            Ok(())
        })
    }

    fn transfer_ownership<'a>(
        &'a self,
        organization_id: &'a str,
        current_owner_id: &'a str,
        new_owner_id: &'a str,
        updated_at: u64,
    ) -> OrgStoreFuture<'a, (Membership, Membership)> {
        Box::pin(async move {
            if current_owner_id == new_owner_id {
                return Err(OrgError::invalid_input(
                    "new owner must be a different user",
                ));
            }
            let lock = for_update::<DB>();
            let mut transaction = self.pool.begin().await.map_err(lifecycle_error)?;
            let sql = query::<DB>(&format!(
                "SELECT id FROM keldstone_organizations WHERE id = ?{lock}"
            ));
            let organization = match sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_optional(&mut *transaction)
                .await
            {
                Ok(row) => row,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(lifecycle_error(error));
                }
            };
            if organization.is_none() {
                let _ = transaction.rollback().await;
                return Err(OrgError::not_found("organization not found"));
            }
            let sql = query::<DB>(
                "UPDATE keldstone_org_memberships \
                 SET role = CASE WHEN user_id = ? THEN 'admin' ELSE 'owner' END, \
                     updated_at = ? \
                 WHERE organization_id = ? \
                 AND ((user_id = ? AND role = 'owner') \
                      OR (user_id = ? AND role <> 'owner'))",
            );
            let updated = match sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(current_owner_id.to_owned())
                .bind(as_i64(updated_at))
                .bind(organization_id.to_owned())
                .bind(current_owner_id.to_owned())
                .bind(new_owner_id.to_owned())
                .execute(&mut *transaction)
                .await
            {
                Ok(updated) => updated,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(lifecycle_error(error));
                }
            };
            if updated.affected() != 2 {
                let _ = transaction.rollback().await;
                return Err(OrgError::conflict(
                    "ownership changed concurrently; retry the transfer",
                ));
            }
            let sql = query::<DB>(
                "SELECT organization_id, user_id, role, created_at, updated_at \
                 FROM keldstone_org_memberships \
                 WHERE organization_id = ? AND user_id = ?",
            );
            let previous_row = match sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .bind(current_owner_id.to_owned())
                .fetch_optional(&mut *transaction)
                .await
            {
                Ok(row) => row,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(lifecycle_error(error));
                }
            };
            let Some(previous_row) = previous_row else {
                let _ = transaction.rollback().await;
                return Err(OrgError::internal("organization store operation failed"));
            };
            let previous_owner = match membership_from_row::<DB>(&previous_row) {
                Ok(membership) => membership,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(error);
                }
            };
            let new_row = match sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .bind(new_owner_id.to_owned())
                .fetch_optional(&mut *transaction)
                .await
            {
                Ok(row) => row,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(lifecycle_error(error));
                }
            };
            let Some(new_row) = new_row else {
                let _ = transaction.rollback().await;
                return Err(OrgError::internal("organization store operation failed"));
            };
            let new_owner = match membership_from_row::<DB>(&new_row) {
                Ok(membership) => membership,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(error);
                }
            };
            transaction.commit().await.map_err(lifecycle_error)?;
            Ok((previous_owner, new_owner))
        })
    }

    fn create_membership<'a>(
        &'a self,
        membership: Membership,
    ) -> OrgStoreFuture<'a, (Membership, bool)> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT organization_id, user_id, role, created_at, updated_at \
                 FROM keldstone_org_memberships \
                 WHERE organization_id = ? AND user_id = ?",
            );
            let existing = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(membership.organization_id.clone())
                .bind(membership.user_id.clone())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            if let Some(row) = existing {
                return Ok((membership_from_row::<DB>(&row)?, false));
            }
            let sql = query::<DB>("SELECT id FROM keldstone_organizations WHERE id = ?");
            let organization = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(membership.organization_id.clone())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            if organization.is_none() {
                return Err(OrgError::not_found("organization not found"));
            }
            let sql = query::<DB>(
                "INSERT INTO keldstone_org_memberships \
                 (organization_id, user_id, role, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?)",
            );
            let inserted = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(membership.organization_id.clone())
                .bind(membership.user_id.clone())
                .bind(membership.role.as_str().to_owned())
                .bind(as_i64(membership.created_at))
                .bind(as_i64(membership.updated_at))
                .execute(&self.pool)
                .await;
            match inserted {
                Ok(_) => Ok((membership, true)),
                Err(error) if is_unique_violation(&error) => {
                    let sql = query::<DB>(
                        "SELECT organization_id, user_id, role, created_at, updated_at \
                         FROM keldstone_org_memberships \
                         WHERE organization_id = ? AND user_id = ?",
                    );
                    let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                        .bind(membership.organization_id.clone())
                        .bind(membership.user_id.clone())
                        .fetch_optional(&self.pool)
                        .await
                        .map_err(store_error)?
                        .ok_or_else(|| OrgError::internal("organization store operation failed"))?;
                    Ok((membership_from_row::<DB>(&row)?, false))
                }
                Err(_) => Err(OrgError::internal("organization store operation failed")),
            }
        })
    }

    fn create_invitation<'a>(&'a self, record: InvitationRecord) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let invitation = record.invitation;
            let sql = query::<DB>(
                "INSERT INTO keldstone_org_invitations \
                 (id, organization_id, email, role, token_hash, invited_by, created_at, \
                  expires_at, accepted_at, accepted_by, revoked_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            );
            let inserted = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(invitation.id)
                .bind(invitation.organization_id)
                .bind(invitation.email)
                .bind(invitation.role.as_str().to_owned())
                .bind(record.token_hash)
                .bind(invitation.invited_by)
                .bind(as_i64(invitation.created_at))
                .bind(as_i64(invitation.expires_at))
                .bind(invitation.accepted_at.map(as_i64))
                .bind(invitation.accepted_by)
                .bind(invitation.revoked_at.map(as_i64))
                .execute(&self.pool)
                .await;
            if let Err(error) = inserted {
                return Err(if is_unique_violation(&error) {
                    OrgError::conflict("invitation already exists")
                } else {
                    store_error(error)
                });
            }
            Ok(())
        })
    }

    fn find_invitation_by_token_hash<'a>(
        &'a self,
        token_hash: &'a str,
    ) -> OrgStoreFuture<'a, Option<InvitationRecord>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {INVITATION_RECORD_COLUMNS} \
                 FROM keldstone_org_invitations WHERE token_hash = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(token_hash.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| invitation_record_from_row::<DB>(&row))
                .transpose()
        })
    }

    fn find_invitation<'a>(
        &'a self,
        organization_id: &'a str,
        invitation_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<Invitation>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {INVITATION_COLUMNS} FROM keldstone_org_invitations \
                 WHERE organization_id = ? AND id = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .bind(invitation_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| invitation_from_row::<DB>(&row)).transpose()
        })
    }

    fn list_invitations<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, Vec<Invitation>> {
        Box::pin(async move {
            let sql = query::<DB>(&format!(
                "SELECT {INVITATION_COLUMNS} FROM keldstone_org_invitations \
                 WHERE organization_id = ? ORDER BY created_at DESC, id ASC"
            ));
            let rows = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(organization_id.to_owned())
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)?;
            rows.iter()
                .map(|row| invitation_from_row::<DB>(row))
                .collect()
        })
    }

    fn revoke_invitation<'a>(
        &'a self,
        organization_id: &'a str,
        invitation_id: &'a str,
        revoked_at: u64,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "UPDATE keldstone_org_invitations SET revoked_at = ? \
                 WHERE organization_id = ? AND id = ? \
                 AND accepted_at IS NULL AND revoked_at IS NULL",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(as_i64(revoked_at))
                .bind(organization_id.to_owned())
                .bind(invitation_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            if result.affected() == 0 {
                return Err(OrgError::not_found("invitation not found"));
            }
            Ok(())
        })
    }

    fn accept_invitation<'a>(
        &'a self,
        token_hash: &'a str,
        user_id: &'a str,
        user_email: &'a str,
        now: u64,
    ) -> OrgStoreFuture<'a, Option<Invitation>> {
        Box::pin(async move {
            let mut transaction = self.pool.begin().await.map_err(store_error)?;
            let sql = query::<DB>(&format!(
                "SELECT {INVITATION_RECORD_COLUMNS} FROM keldstone_org_invitations \
                 WHERE token_hash = ?"
            ));
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(token_hash.to_owned())
                .fetch_optional(&mut *transaction)
                .await;
            let row = match row {
                Ok(row) => row,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(store_error(error));
                }
            };
            let Some(row) = row else {
                let _ = transaction.rollback().await;
                return Ok(None);
            };
            let record = match invitation_record_from_row::<DB>(&row) {
                Ok(record) => record,
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(error);
                }
            };
            let mut invitation = record.invitation;
            if !invitation.is_pending(now)
                || invitation.email != user_email
                || invitation.role == Role::Owner
            {
                let _ = transaction.rollback().await;
                return Ok(None);
            }
            let sql = query::<DB>(
                "INSERT INTO keldstone_org_memberships \
                 (organization_id, user_id, role, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?)",
            );
            let inserted = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(invitation.organization_id.clone())
                .bind(user_id.to_owned())
                .bind(invitation.role.as_str().to_owned())
                .bind(as_i64(now))
                .bind(as_i64(now))
                .execute(&mut *transaction)
                .await;
            if let Err(error) = inserted {
                let _ = transaction.rollback().await;
                return Err(if is_unique_violation(&error) {
                    OrgError::conflict("user is already a member of this organization")
                } else {
                    store_error(error)
                });
            }
            let sql = query::<DB>(
                "UPDATE keldstone_org_invitations \
                 SET accepted_at = ?, accepted_by = ? \
                 WHERE token_hash = ? AND accepted_at IS NULL AND revoked_at IS NULL \
                 AND expires_at > ? AND email = ? AND role <> 'owner'",
            );
            let updated = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(as_i64(now))
                .bind(user_id.to_owned())
                .bind(token_hash.to_owned())
                .bind(as_i64(now))
                .bind(user_email.to_owned())
                .execute(&mut *transaction)
                .await;
            match updated {
                Ok(updated) if updated.affected() == 1 => {}
                Ok(_) => {
                    let _ = transaction.rollback().await;
                    return Ok(None);
                }
                Err(error) => {
                    let _ = transaction.rollback().await;
                    return Err(store_error(error));
                }
            }
            transaction.commit().await.map_err(store_error)?;
            invitation.accepted_at = Some(now);
            invitation.accepted_by = Some(user_id.to_owned());
            Ok(Some(invitation))
        })
    }

    fn find_active_organization<'a>(
        &'a self,
        user_id: &'a str,
    ) -> OrgStoreFuture<'a, Option<ActiveOrganization>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT user_id, organization_id, selected_at \
                 FROM keldstone_org_active WHERE user_id = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user_id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            row.map(|row| {
                Ok(ActiveOrganization {
                    user_id: row.try_get(0).map_err(store_error)?,
                    organization_id: row.try_get(1).map_err(store_error)?,
                    selected_at: as_u64(row.try_get(2).map_err(store_error)?),
                })
            })
            .transpose()
        })
    }

    fn set_active_organization<'a>(&'a self, active: ActiveOrganization) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut transaction = self.pool.begin().await.map_err(store_error)?;
            let sql = query::<DB>("DELETE FROM keldstone_org_active WHERE user_id = ?");
            let deleted = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(active.user_id.clone())
                .execute(&mut *transaction)
                .await;
            if let Err(error) = deleted {
                let _ = transaction.rollback().await;
                return Err(store_error(error));
            }
            let sql = query::<DB>(
                "INSERT INTO keldstone_org_active (user_id, organization_id, selected_at) \
                 VALUES (?, ?, ?)",
            );
            let inserted = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(active.user_id)
                .bind(active.organization_id)
                .bind(as_i64(active.selected_at))
                .execute(&mut *transaction)
                .await;
            if let Err(error) = inserted {
                let _ = transaction.rollback().await;
                return Err(store_error(error));
            }
            transaction.commit().await.map_err(store_error)?;
            Ok(())
        })
    }

    fn clear_active_organization<'a>(
        &'a self,
        user_id: &'a str,
        organization_id: &'a str,
    ) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let sql = query::<DB>(
                "DELETE FROM keldstone_org_active \
                 WHERE user_id = ? AND organization_id = ?",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user_id.to_owned())
                .bind(organization_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }
}
