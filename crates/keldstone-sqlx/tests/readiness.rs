//! Pool saturation and readiness behavior tests.

#![cfg(feature = "readiness")]

use keldstone_sqlx::{
    PoolReadinessPolicy, PoolReadinessState, PoolSaturation, SqlxErrorClass, check_pool_readiness,
};

#[test]
fn policy_clamps_thresholds() {
    assert_eq!(
        PoolReadinessPolicy::default().saturation_threshold_percent(),
        90
    );
    assert_eq!(
        PoolReadinessPolicy::new(0).saturation_threshold_percent(),
        1
    );
    assert_eq!(
        PoolReadinessPolicy::new(101).saturation_threshold_percent(),
        100
    );
    assert_eq!(
        PoolReadinessPolicy::new(75).saturation_threshold_percent(),
        75
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn readiness_reports_ready_saturated_and_closed() {
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("connect to SQLite");

    let snapshot = PoolSaturation::from_pool(&pool);
    assert_eq!(snapshot.max_connections(), 1);
    assert!(!snapshot.is_closed());
    assert!(snapshot.idle() <= snapshot.size());
    assert_eq!(
        snapshot.in_use(),
        snapshot.size().saturating_sub(snapshot.idle())
    );

    let readiness = check_pool_readiness(&pool, PoolReadinessPolicy::default()).await;
    assert!(readiness.is_ready());
    assert_eq!(readiness.state(), PoolReadinessState::Ready);
    assert_eq!(readiness.error_class(), None);
    assert_eq!(readiness.saturation().max_connections(), 1);

    // Holding the only connection makes the pool fully saturated. The default
    // 90 percent threshold therefore reports saturation without waiting for a
    // probe that could not acquire a connection.
    let connection = pool.acquire().await.expect("acquire SQLite connection");
    let snapshot = PoolSaturation::from_pool(&pool);
    assert!(snapshot.is_saturated());
    assert_eq!(snapshot.utilization_percent(), 100);
    assert_eq!(snapshot.in_use(), 1);
    let readiness = check_pool_readiness(&pool, PoolReadinessPolicy::default()).await;
    assert_eq!(readiness.state(), PoolReadinessState::Saturated);
    assert!(!readiness.is_ready());
    assert_eq!(readiness.error_class(), None);
    assert_eq!(readiness.saturation().in_use(), 1);
    drop(connection);

    pool.close().await;
    let readiness = check_pool_readiness(&pool, PoolReadinessPolicy::default()).await;
    assert_eq!(readiness.state(), PoolReadinessState::Closed);
    assert!(!readiness.is_ready());
    assert!(readiness.saturation().is_closed());
    assert_eq!(readiness.error_class(), None);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn readiness_probe_failure_is_classified_without_error_text() {
    use std::time::Duration;

    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let directory = std::env::temp_dir().join(format!(
        "keldstone-missing-sqlite-dir-{}-{nonce}",
        std::process::id()
    ));
    let path = directory.join("database.sqlite");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy_with(options);

    let readiness = check_pool_readiness(&pool, PoolReadinessPolicy::default()).await;
    assert_eq!(readiness.state(), PoolReadinessState::ProbeFailed);
    assert!(!readiness.is_ready());
    assert!(readiness.error_class().is_some());
    assert_ne!(readiness.error_class(), Some(SqlxErrorClass::Other));
    let rendered = format!("{readiness:?}");
    assert!(
        !rendered.contains("database.sqlite"),
        "path leaked into readiness result: {rendered}"
    );
    pool.close().await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn readiness_waits_briefly_for_a_returning_single_connection() {
    use sqlx::sqlite::SqlitePoolOptions;
    use std::time::Duration;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("connect to SQLite");
    let connection = pool.acquire().await.expect("acquire SQLite connection");
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1)).await;
        drop(connection);
    });
    let readiness = check_pool_readiness(&pool, PoolReadinessPolicy::default()).await;
    release.await.expect("release connection");
    assert_eq!(readiness.state(), PoolReadinessState::Ready);
    assert!(readiness.is_ready());
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn readiness_can_back_a_keldstone_health_check() {
    use std::time::Duration;

    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .connect("sqlite::memory:")
        .await
        .expect("connect to SQLite");
    let health = keldstone::Health::new()
        .check_async("database", move || {
            let pool = pool.clone();
            async move {
                check_pool_readiness(&pool, PoolReadinessPolicy::default())
                    .await
                    .is_ready()
            }
        })
        .with_async_timeout(Duration::from_secs(2));

    assert!(health.is_ready_async().await);
}

#[cfg(feature = "postgres")]
#[test]
fn postgres_readiness_helper_compiles() {
    let _ = check_pool_readiness::<sqlx::Postgres>;
    let _ = PoolSaturation::from_pool::<sqlx::Postgres>;
}

#[cfg(feature = "mysql")]
#[test]
fn mysql_readiness_helper_compiles() {
    let _ = check_pool_readiness::<sqlx::MySql>;
    let _ = PoolSaturation::from_pool::<sqlx::MySql>;
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_readiness_helper_compiles() {
    let _ = check_pool_readiness::<sqlx::Sqlite>;
    let _ = PoolSaturation::from_pool::<sqlx::Sqlite>;
}
