//! Database-driver integration tests.
//!
//! SQLite coverage runs unconditionally in the unit tests. PostgreSQL and MySQL
//! tests are enabled by their Cargo features and skip unless the corresponding
//! URL is present:
//!
//! ```sh
//! KELDSTONE_TEST_POSTGRES_URL=postgres://... cargo test -p keldstone-sqlx \
//!   --features sessions,postgres --test drivers
//! KELDSTONE_TEST_MYSQL_URL=mysql://... cargo test -p keldstone-sqlx \
//!   --features sessions,mysql --test drivers
//! ```

#![cfg(all(feature = "sessions", any(feature = "postgres", feature = "mysql")))]

use std::time::{Duration, SystemTime};

use keldstone::sessions::{SessionRecord, SessionStore};
use keldstone_sqlx::{CREATE_SESSIONS_TABLE_SQL, SqlxSessionStore};
use serde_json::json;

fn record(user: &str, expires_at: SystemTime) -> SessionRecord {
    SessionRecord {
        data: serde_json::from_value(json!({ "user": user })).unwrap(),
        expires_at,
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_store_round_trips_and_purges_expired_sessions() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL session test: KELDSTONE_TEST_POSTGRES_URL is not set");
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("connect to PostgreSQL");
    sqlx::query(CREATE_SESSIONS_TABLE_SQL)
        .execute(&pool)
        .await
        .expect("create sessions table");
    sqlx::query("DELETE FROM keldstone_sessions")
        .execute(&pool)
        .await
        .expect("clear sessions table");
    let store = SqlxSessionStore::from_pool(pool.clone());
    let live = SystemTime::now() + Duration::from_secs(60);
    store.save("live", record("alice", live)).await.unwrap();
    store
        .save(
            "old",
            record("bob", SystemTime::now() - Duration::from_secs(60)),
        )
        .await
        .unwrap();
    assert_eq!(
        store.load("live").await.unwrap().unwrap().data["user"],
        "alice"
    );
    assert!(store.load("old").await.unwrap().is_none());
    store.purge_expired().await.unwrap();
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remaining, 1);
    assert!(store.load("live").await.unwrap().is_some());
    store.delete("live").await.unwrap();
    assert!(store.load("live").await.unwrap().is_none());
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_store_round_trips_and_purges_expired_sessions() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_MYSQL_URL") else {
        eprintln!("skipping MySQL session test: KELDSTONE_TEST_MYSQL_URL is not set");
        return;
    };
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("connect to MySQL");
    sqlx::query(CREATE_SESSIONS_TABLE_SQL)
        .execute(&pool)
        .await
        .expect("create sessions table");
    sqlx::query("DELETE FROM keldstone_sessions")
        .execute(&pool)
        .await
        .expect("clear sessions table");
    let store = SqlxSessionStore::from_pool(pool.clone());
    let live = SystemTime::now() + Duration::from_secs(60);
    store.save("live", record("alice", live)).await.unwrap();
    store
        .save(
            "old",
            record("bob", SystemTime::now() - Duration::from_secs(60)),
        )
        .await
        .unwrap();
    assert_eq!(
        store.load("live").await.unwrap().unwrap().data["user"],
        "alice"
    );
    assert!(store.load("old").await.unwrap().is_none());
    store.purge_expired().await.unwrap();
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remaining, 1);
    assert!(store.load("live").await.unwrap().is_some());
    store.delete("live").await.unwrap();
    assert!(store.load("live").await.unwrap().is_none());
}
