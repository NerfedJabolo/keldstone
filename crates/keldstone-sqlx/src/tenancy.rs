//! Postgres transaction-scoped tenant context for RLS.

use keldstone_tenancy::TenantId;
use sqlx::{Postgres, Transaction};

use crate::DbError;

/// Begin a Postgres transaction and set `app.tenant_id` with transaction-local
/// scope for row-level security policies.
///
/// The caller owns commit/rollback. The setting cannot leak to another pooled
/// connection because it is scoped to this transaction. Applications must
/// still enable RLS policies and call this helper for tenant-scoped queries.
pub async fn begin_tenant_transaction<'a>(
    pool: &'a sqlx::PgPool,
    tenant: &TenantId,
) -> Result<Transaction<'a, Postgres>, DbError> {
    let mut transaction = pool.begin().await.map_err(DbError)?;
    sqlx::query("SELECT set_config('app.tenant_id', $1, true)")
        .bind(tenant.as_str())
        .execute(&mut *transaction)
        .await
        .map_err(DbError)?;
    Ok(transaction)
}
