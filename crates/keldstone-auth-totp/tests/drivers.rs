#![cfg(any(feature = "postgres", feature = "mysql"))]

//! Env-gated round-trip tests for the PostgreSQL and MySQL SQLx stores.
//!
//! These tests are compiled with the matching driver features. They skip at
//! runtime when `KELDSTONE_TEST_POSTGRES_URL` or `KELDSTONE_TEST_MYSQL_URL` is not
//! set, matching the workspace's other SQLx driver tests.

use keldstone_auth_totp::{
    EncryptedSecret, SqlxTotpStore, TotpKeyId, TotpParameters, TotpRecord, TotpStatus, TotpStore,
};

fn record(user_id: &str, key_id: Option<&str>, revision: u64) -> TotpRecord {
    let secret = match key_id {
        Some(key_id) => EncryptedSecret::with_key_id(
            TotpKeyId::new(key_id).expect("key id"),
            vec![1, 2, 3, 4],
            [5; 12],
        ),
        None => EncryptedSecret::new(vec![1, 2, 3, 4], [5; 12]),
    };
    TotpRecord {
        user_id: user_id.to_owned(),
        secret,
        parameters: TotpParameters::default(),
        status: TotpStatus::Pending,
        last_used_counter: None,
        recovery_code_hashes: vec!["digest".to_owned()],
        created_at: 10,
        confirmed_at: None,
        revision,
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_totp_store_round_trips_versioned_and_legacy_rows_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("postgres pool");
    sqlx::query("DROP TABLE IF EXISTS keldstone_auth_totp")
        .execute(&pool)
        .await
        .expect("drop table");
    keldstone_auth_totp::setup_totp_postgres(&pool)
        .await
        .expect("setup");
    keldstone_auth_totp::setup_totp_postgres(&pool)
        .await
        .expect("setup is idempotent");
    keldstone_auth_totp::migrate_totp_postgres(&pool)
        .await
        .expect("migrate is idempotent");

    let store = SqlxTotpStore::new(pool);
    let versioned = record("driver-user", Some("v2"), 0);
    let legacy = record("legacy-user", None, 0);
    assert!(store.insert(versioned.clone()).await.expect("insert"));
    assert!(store.insert(legacy.clone()).await.expect("insert"));
    assert_eq!(
        store.get("driver-user").await.expect("get"),
        Some(versioned.clone())
    );
    assert_eq!(store.get("legacy-user").await.expect("get"), Some(legacy));

    let mut updated = record("driver-user", Some("v3"), 1);
    updated.status = TotpStatus::Active;
    assert!(
        store
            .compare_and_swap(updated.clone(), 0)
            .await
            .expect("compare and swap")
    );
    assert_eq!(store.get("driver-user").await.expect("get"), Some(updated));
    assert!(store.delete("driver-user").await.expect("delete"));
    assert!(store.delete("legacy-user").await.expect("delete"));
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_totp_store_round_trips_versioned_and_legacy_rows_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_MYSQL_URL") else {
        return;
    };
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("mysql pool");
    sqlx::query("DROP TABLE IF EXISTS keldstone_auth_totp")
        .execute(&pool)
        .await
        .expect("drop table");
    keldstone_auth_totp::setup_totp_mysql(&pool)
        .await
        .expect("setup");
    keldstone_auth_totp::setup_totp_mysql(&pool)
        .await
        .expect("setup is idempotent");
    keldstone_auth_totp::migrate_totp_mysql(&pool)
        .await
        .expect("migrate is idempotent");

    let store = SqlxTotpStore::new(pool);
    let versioned = record("driver-user", Some("v2"), 0);
    let legacy = record("legacy-user", None, 0);
    assert!(store.insert(versioned.clone()).await.expect("insert"));
    assert!(store.insert(legacy.clone()).await.expect("insert"));
    assert_eq!(
        store.get("driver-user").await.expect("get"),
        Some(versioned.clone())
    );
    assert_eq!(store.get("legacy-user").await.expect("get"), Some(legacy));

    let mut updated = record("driver-user", Some("v3"), 1);
    updated.status = TotpStatus::Active;
    assert!(
        store
            .compare_and_swap(updated.clone(), 0)
            .await
            .expect("compare and swap")
    );
    assert_eq!(store.get("driver-user").await.expect("get"), Some(updated));
    assert!(store.delete("driver-user").await.expect("delete"));
    assert!(store.delete("legacy-user").await.expect("delete"));
}
