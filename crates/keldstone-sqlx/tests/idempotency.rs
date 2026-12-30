#![cfg(all(feature = "idempotency", feature = "sqlite"))]

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone::http::{HeaderMap, HeaderValue, StatusCode};
use keldstone::{IdempotencyClaim, IdempotencyResponse, IdempotencyStore, MemoryIdempotencyStore};
use keldstone_clock::{Clock, ManualClock};
use keldstone_sqlx::{
    CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL, CREATE_IDEMPOTENCY_TABLE_SQL, IDEMPOTENCY_TABLE,
    SqlxIdempotencyStore, setup_idempotency,
};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

fn response(body: &[u8]) -> IdempotencyResponse {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("text/plain"));
    headers.insert("x-idempotency-test", HeaderValue::from_static("stored"));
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

async fn lifecycle(store: &dyn IdempotencyStore) {
    let ttl = Duration::from_secs(60);
    let lease = Duration::from_secs(30);

    assert!(matches!(
        store
            .begin("orders:42", "fingerprint-1", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    match store
        .begin("orders:42", "fingerprint-1", ttl, lease)
        .await
        .unwrap()
    {
        IdempotencyClaim::InProgress { retry_after } => {
            assert!(retry_after > Duration::ZERO);
            assert!(retry_after <= lease);
        }
        other => panic!("expected an in-progress claim, got {other:?}"),
    }
    assert!(matches!(
        store
            .begin("orders:42", "fingerprint-2", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Mismatch
    ));

    let error = store
        .complete("orders:42", "fingerprint-2", response(b"wrong"), ttl)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "idempotency claim is no longer pending");

    let stored = response(b"created");
    store
        .complete("orders:42", "fingerprint-1", stored.clone(), ttl)
        .await
        .unwrap();
    let error = store
        .complete("orders:42", "fingerprint-1", stored.clone(), ttl)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "idempotency claim is no longer pending");
    assert_completed(
        store
            .begin("orders:42", "fingerprint-1", ttl, lease)
            .await
            .unwrap(),
        &stored,
    );
    assert!(matches!(
        store
            .begin("orders:42", "fingerprint-2", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Mismatch
    ));

    store.abort("orders:42", "fingerprint-1").await.unwrap();
    assert_completed(
        store
            .begin("orders:42", "fingerprint-1", ttl, lease)
            .await
            .unwrap(),
        &stored,
    );

    assert!(matches!(
        store
            .begin("orders:43", "fingerprint-3", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    store.abort("orders:43", "fingerprint-other").await.unwrap();
    assert!(matches!(
        store
            .begin("orders:43", "fingerprint-3", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::InProgress { .. }
    ));
    store.abort("orders:43", "fingerprint-3").await.unwrap();
    assert!(matches!(
        store
            .begin("orders:43", "fingerprint-4", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    let error = store
        .complete("orders:43", "fingerprint-3", response(b"stale"), ttl)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "idempotency claim is no longer pending");
}

async fn sqlite_store() -> SqlxIdempotencyStore<sqlx::Sqlite> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    setup_idempotency(&pool).await.unwrap();
    SqlxIdempotencyStore::from_pool(pool)
}

#[tokio::test]
async fn memory_and_sqlite_share_the_begin_complete_abort_lifecycle() {
    lifecycle(&MemoryIdempotencyStore::default()).await;
    lifecycle(&sqlite_store().await).await;
}

#[tokio::test]
async fn sqlite_store_uses_the_injected_clock() {
    let manual = Arc::new(ManualClock::new(
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    ));
    let clock: Arc<dyn Clock> = manual.clone();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    setup_idempotency(&pool).await.unwrap();
    let store = SqlxIdempotencyStore::from_pool(pool).with_clock(clock);
    let ttl = Duration::from_secs(60);
    let lease = Duration::from_secs(30);
    assert!(matches!(
        store
            .begin("clocked", "fingerprint", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    store
        .complete("clocked", "fingerprint", response(b"stored"), ttl)
        .await
        .unwrap();
    assert_completed(
        store
            .begin("clocked", "fingerprint", ttl, lease)
            .await
            .unwrap(),
        &response(b"stored"),
    );
    manual.advance(Duration::from_secs(61));
    assert!(matches!(
        store
            .begin("clocked", "fingerprint", ttl, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
}

#[tokio::test]
async fn expired_claims_are_reclaimed_and_stale_completions_are_rejected() {
    let store = sqlite_store().await;
    let ttl = Duration::from_millis(100);
    let lease = Duration::from_millis(30);
    let ttl_long = Duration::from_secs(60);

    assert!(matches!(
        store
            .begin("expiry", "fingerprint-1", ttl_long, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    tokio::time::sleep(Duration::from_millis(90)).await;
    let error = store
        .complete("expiry", "fingerprint-1", response(b"late"), ttl)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "idempotency claim is no longer pending");
    assert!(matches!(
        store
            .begin("expiry", "fingerprint-2", ttl_long, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    assert!(matches!(
        store
            .begin("expiry", "fingerprint-1", ttl_long, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Mismatch
    ));

    let stored = response(b"completed");
    store
        .complete("expiry", "fingerprint-2", stored.clone(), ttl)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(matches!(
        store
            .begin("expiry", "fingerprint-3", ttl_long, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    assert!(matches!(
        store
            .begin("expiry", "fingerprint-2", ttl_long, lease)
            .await
            .unwrap(),
        IdempotencyClaim::Mismatch
    ));
}

#[tokio::test]
async fn purge_expired_removes_only_expired_rows() {
    let store = sqlite_store().await;
    assert!(matches!(
        store
            .begin(
                "purge-live",
                "fingerprint-live",
                Duration::from_secs(60),
                Duration::from_secs(60)
            )
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    assert!(matches!(
        store
            .begin(
                "purge-stale",
                "fingerprint-stale",
                Duration::from_secs(60),
                Duration::from_millis(1)
            )
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    tokio::time::sleep(Duration::from_millis(30)).await;
    store.purge_expired().await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_idempotency")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);
    assert!(matches!(
        store
            .begin(
                "purge-live",
                "fingerprint-live",
                Duration::from_secs(60),
                Duration::from_secs(30)
            )
            .await
            .unwrap(),
        IdempotencyClaim::InProgress { .. }
    ));
}

#[tokio::test]
async fn long_and_sql_metacharacter_keys_and_fingerprints_round_trip() {
    let store = sqlite_store().await;
    let key = format!(
        "{}'); DROP TABLE {IDEMPOTENCY_TABLE}; --",
        "k".repeat(16 * 1024)
    );
    let fingerprint = "fingerprint'); DELETE FROM keldstone_idempotency; --";
    let ttl = Duration::from_secs(60);
    let lease = Duration::from_secs(30);

    assert!(matches!(
        store.begin(&key, fingerprint, ttl, lease).await.unwrap(),
        IdempotencyClaim::Acquired
    ));
    let stored = response(b"hostile input is still data");
    store
        .complete(&key, fingerprint, stored.clone(), ttl)
        .await
        .unwrap();
    assert_completed(
        store.begin(&key, fingerprint, ttl, lease).await.unwrap(),
        &stored,
    );

    let hash: String = sqlx::query_scalar(
        "SELECT key_hash FROM keldstone_idempotency WHERE state = 'complete' LIMIT 1",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(hash.len(), 64);
    assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert!(!hash.contains("DROP"));

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_idempotency")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);
}

fn temporary_database() -> std::path::PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "keldstone-sqlx-idempotency-{}-{unique}.db",
        std::process::id()
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_begin_claims_have_exactly_one_winner() {
    const TASKS: usize = 8;

    let path = temporary_database();
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    let pool: SqlitePool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await
        .unwrap();
    setup_idempotency(&pool).await.unwrap();
    let store = SqlxIdempotencyStore::from_pool(pool.clone());
    let barrier = Arc::new(tokio::sync::Barrier::new(TASKS));
    let mut tasks = Vec::with_capacity(TASKS);
    for _ in 0..TASKS {
        let store = store.clone();
        let barrier = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            store
                .begin(
                    "race",
                    "race-fingerprint",
                    Duration::from_secs(60),
                    Duration::from_secs(30),
                )
                .await
        }));
    }

    let mut acquired = 0;
    let mut in_progress = 0;
    for task in tasks {
        match task.await.unwrap().unwrap() {
            IdempotencyClaim::Acquired => acquired += 1,
            IdempotencyClaim::InProgress { retry_after } => {
                assert!(retry_after > Duration::ZERO);
                in_progress += 1;
            }
            other => panic!("unexpected concurrent claim: {other:?}"),
        }
    }
    assert_eq!(acquired, 1);
    assert_eq!(in_progress, TASKS - 1);

    pool.close().await;
    let path = path.to_string_lossy().into_owned();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{path}-wal"));
    let _ = std::fs::remove_file(format!("{path}-shm"));
}

#[test]
fn ddl_constant_names_the_fixed_table() {
    assert!(CREATE_IDEMPOTENCY_TABLE_SQL.contains(IDEMPOTENCY_TABLE));
    assert!(CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL.contains(IDEMPOTENCY_TABLE));
    assert!(CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL.contains("response LONGTEXT NOT NULL"));
}
