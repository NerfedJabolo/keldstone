#![cfg(any(feature = "postgres", feature = "mysql"))]

use std::time::SystemTime;

use keldstone_auth_session::{AuthService, AuthStore, AuthToken, TokenPurpose};

async fn assert_driver<DB>(store: keldstone_auth_sqlx::SqlxAuthStore<DB>)
where
    DB: sqlx::Database + Send + Sync + 'static,
    keldstone_auth_sqlx::SqlxAuthStore<DB>: AuthStore,
{
    let user = store
        .create_user("driver@example.com", Some("hash"))
        .await
        .expect("create");
    assert_eq!(
        store
            .find_by_email("driver@example.com")
            .await
            .expect("find")
            .expect("user")
            .id,
        user.id
    );
    store
        .store_token(AuthToken {
            token_hash: "hash-1".to_owned(),
            user_id: user.id.clone(),
            purpose: TokenPurpose::EmailVerification,
            expires_at: SystemTime::now() + std::time::Duration::from_secs(60),
        })
        .await
        .expect("token");
    assert_eq!(
        store
            .consume_token("hash-1", TokenPurpose::EmailVerification, SystemTime::now())
            .await
            .expect("consume"),
        Some(user.id.clone())
    );
    store
        .link_external_identity("oidc", "subject-1", &user.id)
        .await
        .expect("link");
    assert_eq!(
        store
            .find_external_identity("oidc", "subject-1")
            .await
            .expect("lookup"),
        Some(user.id)
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_auth_store_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("pool");
    for table in [
        "keldstone_auth_users",
        "keldstone_auth_tokens",
        "keldstone_auth_remember",
        "keldstone_auth_sessions",
        "keldstone_auth_identities",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&pool)
            .await
            .expect("drop");
    }
    keldstone_auth_sqlx::setup_postgres(&pool)
        .await
        .expect("setup");
    assert_driver(keldstone_auth_sqlx::SqlxAuthStore::new(pool.clone())).await;

    let service = AuthService::new(keldstone_auth_sqlx::SqlxAuthStore::new(pool));
    service
        .register("service@example.com", "password123")
        .await
        .expect("register");
    assert!(
        service
            .login("service@example.com", "password123")
            .await
            .is_ok()
    );
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_auth_store_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_MYSQL_URL") else {
        return;
    };
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("pool");
    for table in [
        "keldstone_auth_users",
        "keldstone_auth_tokens",
        "keldstone_auth_remember",
        "keldstone_auth_sessions",
        "keldstone_auth_identities",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&pool)
            .await
            .expect("drop");
    }
    keldstone_auth_sqlx::setup_mysql(&pool)
        .await
        .expect("setup");
    assert_driver(keldstone_auth_sqlx::SqlxAuthStore::new(pool.clone())).await;

    let service = AuthService::new(keldstone_auth_sqlx::SqlxAuthStore::new(pool));
    service
        .register("service@example.com", "password123")
        .await
        .expect("register");
    assert!(
        service
            .login("service@example.com", "password123")
            .await
            .is_ok()
    );
}
