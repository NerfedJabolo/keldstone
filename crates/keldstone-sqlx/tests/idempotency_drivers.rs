//! Database-driver idempotency tests.
//!
//! SQLite coverage lives in `tests/idempotency.rs`. PostgreSQL and MySQL tests
//! are enabled by their Cargo features and skip unless the corresponding URL is
//! present:
//!
//! ```sh
//! KELDSTONE_TEST_POSTGRES_URL=postgres://... cargo test -p keldstone-sqlx \
//!   --features idempotency,postgres --test idempotency_drivers
//! KELDSTONE_TEST_MYSQL_URL=mysql://... cargo test -p keldstone-sqlx \
//!   --features idempotency,mysql --test idempotency_drivers
//! ```

#![cfg(all(feature = "idempotency", any(feature = "postgres", feature = "mysql")))]

use std::time::Duration;

use keldstone::http::{HeaderMap, HeaderValue, StatusCode};
use keldstone::{IdempotencyClaim, IdempotencyResponse, IdempotencyStore};
use keldstone_sqlx::{SqlxIdempotencyStore, setup_idempotency};

fn response(body: &[u8]) -> IdempotencyResponse {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("text/plain"));
    IdempotencyResponse {
        status: StatusCode::CREATED,
        headers,
        body: body.to_vec().into(),
    }
}

fn assert_completed(claim: IdempotencyClaim, expected: &IdempotencyResponse) {
    match claim {
        IdempotencyClaim::Completed(stored) => {
            assert_eq!(stored.status, expected.status);
            assert_eq!(stored.headers, expected.headers);
            assert_eq!(stored.body, expected.body);
        }
        other => panic!("expected a completed claim, got {other:?}"),
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_store_round_trips_and_replays_large_responses() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL idempotency test: KELDSTONE_TEST_POSTGRES_URL is not set");
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to PostgreSQL");
    setup_idempotency(&pool)
        .await
        .expect("create idempotency table");
    sqlx::query("DELETE FROM keldstone_idempotency")
        .execute(&pool)
        .await
        .expect("clear idempotency table");
    let store = SqlxIdempotencyStore::from_pool(pool);
    let ttl = Duration::from_secs(60);
    let lease = Duration::from_secs(30);

    assert!(matches!(
        store
            .begin("postgres-key", "fingerprint-1", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    assert!(matches!(
        store
            .begin("postgres-key", "fingerprint-1", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::InProgress { .. }
    ));
    assert!(matches!(
        store
            .begin("postgres-key", "fingerprint-2", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Mismatch
    ));

    let stored = response(&vec![b'p'; 70_000]);
    store
        .complete("postgres-key", "fingerprint-1", stored.clone(), ttl)
        .await
        .unwrap();
    assert_completed(
        store
            .begin("postgres-key", "fingerprint-1", ttl, lease)
            .await
            .unwrap(),
        &stored,
    );
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_store_round_trips_and_replays_large_responses() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_MYSQL_URL") else {
        eprintln!("skipping MySQL idempotency test: KELDSTONE_TEST_MYSQL_URL is not set");
        return;
    };
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to MySQL");
    setup_idempotency(&pool)
        .await
        .expect("create idempotency table");
    sqlx::query("DELETE FROM keldstone_idempotency")
        .execute(&pool)
        .await
        .expect("clear idempotency table");
    let store = SqlxIdempotencyStore::from_pool(pool);
    let ttl = Duration::from_secs(60);
    let lease = Duration::from_secs(30);

    assert!(matches!(
        store
            .begin("mysql-key", "fingerprint-1", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    assert!(matches!(
        store
            .begin("mysql-key", "fingerprint-1", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::InProgress { .. }
    ));
    assert!(matches!(
        store
            .begin("mysql-key", "fingerprint-2", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Mismatch
    ));

    let stored = response(&vec![b'm'; 70_000]);
    store
        .complete("mysql-key", "fingerprint-1", stored.clone(), ttl)
        .await
        .unwrap();
    assert_completed(
        store
            .begin("mysql-key", "fingerprint-1", ttl, lease)
            .await
            .unwrap(),
        &stored,
    );
}
