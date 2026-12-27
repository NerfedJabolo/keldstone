#![cfg(any(feature = "postgres", feature = "mysql", feature = "redis"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use rustify_jobs::{Job, JobClient, JobFilter, JobOptions, JobStatus, Worker};

#[derive(Debug, Serialize, Deserialize)]
struct DriverJob {
    value: u32,
}

impl Job for DriverJob {
    const NAME: &'static str = "driver_job";
}

async fn assert_backend(client: JobClient) {
    let worker = Worker::new(client.clone(), ())
        .register::<DriverJob, _, _>(|_context, _job| async move { Ok(()) });
    let id = client
        .enqueue(DriverJob { value: 1 })
        .await
        .expect("enqueue");
    assert!(worker.run_once().await.expect("run"));
    let summary = client
        .get(&id)
        .await
        .expect("get")
        .expect("job should exist");
    assert_eq!(summary.status, JobStatus::Completed);
    assert_eq!(
        client
            .list(JobFilter {
                status: Some(JobStatus::Completed),
                ..JobFilter::default()
            })
            .await
            .expect("list")
            .len(),
        1
    );
    assert_eq!(client.purge(None).await.expect("purge"), 1);

    let unique_key = format!("driver-unique-{}", std::process::id());
    let unique_options = JobOptions {
        queue: "unique".to_owned(),
        unique_key: Some(unique_key),
        ..JobOptions::default()
    };
    let first = client
        .enqueue_with_options(DriverJob { value: 2 }, unique_options.clone())
        .await
        .expect("enqueue unique");
    let duplicate = client
        .enqueue_with_options(DriverJob { value: 2 }, unique_options.clone())
        .await
        .expect("enqueue duplicate");
    assert_eq!(first, duplicate);
    client.cancel(&first).await.expect("cancel unique");
    let replacement = client
        .enqueue_with_options(DriverJob { value: 2 }, unique_options)
        .await
        .expect("enqueue replacement");
    assert_ne!(first, replacement);
    client
        .cancel(&replacement)
        .await
        .expect("cancel replacement");
    assert_eq!(client.purge(None).await.expect("purge unique"), 2);

    let delayed = JobOptions {
        delay: Some(Duration::from_millis(25)),
        ..JobOptions::default()
    };
    let delayed_id = client
        .enqueue_with_options(DriverJob { value: 3 }, delayed)
        .await
        .expect("enqueue delayed");
    assert!(!worker.run_once().await.expect("early run"));
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(worker.run_once().await.expect("due run"));
    assert_eq!(
        client
            .get(&delayed_id)
            .await
            .expect("get delayed")
            .expect("delayed job")
            .status,
        JobStatus::Completed
    );
    assert_eq!(client.purge(None).await.expect("purge delayed"), 1);

    let attempts = Arc::new(AtomicUsize::new(0));
    let retry_worker = Worker::new(client.clone(), Arc::clone(&attempts))
        .queues(["retry"])
        .register::<DriverJob, _, _>(|context, _job| {
            let attempts = Arc::clone(context.state());
            async move {
                if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(std::io::Error::other("retry once").into());
                }
                Ok(())
            }
        });
    let retry_options = JobOptions {
        queue: "retry".to_owned(),
        max_attempts: 2,
        retry_backoff: Duration::from_millis(5),
        ..JobOptions::default()
    };
    let retry_id = client
        .enqueue_with_options(DriverJob { value: 4 }, retry_options)
        .await
        .expect("enqueue retry");
    assert!(retry_worker.run_once().await.expect("first attempt"));
    assert_eq!(
        client
            .get(&retry_id)
            .await
            .expect("get retry")
            .expect("retry job")
            .status,
        JobStatus::Queued
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(retry_worker.run_once().await.expect("second attempt"));
    assert_eq!(
        client
            .get(&retry_id)
            .await
            .expect("get retry")
            .expect("retry job")
            .status,
        JobStatus::Completed
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(client.purge(None).await.expect("purge retry"), 1);
}

#[cfg(feature = "redis")]
#[tokio::test]
async fn redis_backend_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("RUSTIFY_REDIS_URL") else {
        return;
    };
    let prefix = format!("rustify_jobs_test_{}", std::process::id());
    let client = JobClient::redis_with_prefix(&url, prefix)
        .await
        .expect("redis jobs client");
    assert_backend(client).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_backend_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("RUSTIFY_TEST_POSTGRES_URL") else {
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("postgres pool");
    sqlx::query("DROP TABLE IF EXISTS rustify_jobs")
        .execute(&pool)
        .await
        .expect("drop table");
    rustify_jobs::setup_postgres(&pool).await.expect("setup");
    let client = JobClient::postgres(pool.clone());
    assert_backend(client.clone()).await;
    let mut transaction = pool.begin().await.expect("postgres transaction");
    let id = rustify_jobs::enqueue_in_postgres_transaction(
        &mut transaction,
        DriverJob { value: 9 },
        JobOptions {
            queue: "transaction".to_owned(),
            ..JobOptions::default()
        },
    )
    .await
    .expect("transactional enqueue");
    transaction.commit().await.expect("commit");
    assert!(client.get(&id).await.expect("get").is_some());
    client.purge(None).await.expect("purge transaction job");
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_backend_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("RUSTIFY_TEST_MYSQL_URL") else {
        return;
    };
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("mysql pool");
    sqlx::query("DROP TABLE IF EXISTS rustify_jobs")
        .execute(&pool)
        .await
        .expect("drop table");
    rustify_jobs::setup_mysql(&pool).await.expect("setup");
    let client = JobClient::mysql(pool.clone());
    assert_backend(client.clone()).await;
    let mut transaction = pool.begin().await.expect("mysql transaction");
    let id = rustify_jobs::enqueue_in_mysql_transaction(
        &mut transaction,
        DriverJob { value: 9 },
        JobOptions {
            queue: "transaction".to_owned(),
            ..JobOptions::default()
        },
    )
    .await
    .expect("transactional enqueue");
    transaction.commit().await.expect("commit");
    assert!(client.get(&id).await.expect("get").is_some());
    client.purge(None).await.expect("purge transaction job");
}
