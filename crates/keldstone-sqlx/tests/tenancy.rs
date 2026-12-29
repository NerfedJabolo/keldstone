//! PostgreSQL tenant transaction helper test.

#![cfg(feature = "tenancy")]

use keldstone_sqlx::begin_tenant_transaction;
use keldstone_tenancy::TenantId;

#[tokio::test]
async fn tenant_setting_is_transaction_local() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL tenancy test: KELDSTONE_TEST_POSTGRES_URL is not set");
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("connect to PostgreSQL");
    let tenant = TenantId::new("acme").unwrap();
    let mut transaction = begin_tenant_transaction(&pool, &tenant)
        .await
        .expect("begin tenant transaction");
    let current: Option<String> =
        sqlx::query_scalar("SELECT current_setting('app.tenant_id', true)")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
    assert_eq!(current.as_deref(), Some("acme"));
    transaction.commit().await.unwrap();

    let after_commit: Option<String> =
        sqlx::query_scalar("SELECT current_setting('app.tenant_id', true)")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(after_commit.as_deref().is_none_or(str::is_empty));
}
