#![cfg(any(feature = "postgres", feature = "mysql", feature = "redis"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use keldstone_jobs::{Job, JobClient, JobFilter, JobOptions, JobStatus, Worker};

#[cfg(feature = "postgres")]
static POSTGRES_JOBS_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
    let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
        return;
    };
    let prefix = format!("keldstone_jobs_test_{}", std::process::id());
    let client = JobClient::redis_with_prefix(&url, prefix)
        .await
        .expect("redis jobs client");
    assert_backend(client).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_backend_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        return;
    };
    let _guard = POSTGRES_JOBS_TEST_LOCK.lock().await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("postgres pool");
    sqlx::query("DROP TABLE IF EXISTS keldstone_jobs")
        .execute(&pool)
        .await
        .expect("drop table");
    keldstone_jobs::setup_postgres(&pool).await.expect("setup");
    let client = JobClient::postgres(pool.clone());
    assert_backend(client.clone()).await;
    let mut transaction = pool.begin().await.expect("postgres transaction");
    let id = keldstone_jobs::enqueue_in_postgres_transaction(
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

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_wakeup_dispatches_without_polling_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        return;
    };
    let _guard = POSTGRES_JOBS_TEST_LOCK.lock().await;
    let application_name = format!("keldstone_jobs_wakeup_test_{}", std::process::id());
    let options: sqlx::postgres::PgConnectOptions = url.parse().expect("postgres url");
    let options = options.application_name(&application_name);
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .expect("postgres pool");
    sqlx::query("DROP TABLE IF EXISTS keldstone_jobs")
        .execute(&pool)
        .await
        .expect("drop table");
    keldstone_jobs::setup_postgres(&pool).await.expect("setup");
    let client = JobClient::postgres(pool.clone());
    let (completed_tx, mut completed_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let worker = Worker::new(client.clone(), completed_tx)
        .register::<DriverJob, _, _>(|context, _job| async move {
            let _ = context.state().send(context.job_id().to_owned());
            Ok(())
        })
        .poll_interval(Duration::from_secs(3600))
        .wakeups(true);
    let handle = worker.spawn_until(std::future::pending());

    // Wait until the worker's dedicated LISTEN connection subscribes so this
    // test cannot pass merely because the enqueue raced listener startup.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let listener_pid = loop {
        let pid: Option<i32> = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity \
             WHERE application_name = $1 AND query LIKE 'LISTEN%' \
             ORDER BY backend_start DESC LIMIT 1",
        )
        .bind(&application_name)
        .fetch_optional(&pool)
        .await
        .expect("listener query");
        if let Some(pid) = pid {
            break pid;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "PostgreSQL jobs wakeup listener did not subscribe"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };

    let id = client
        .enqueue(DriverJob { value: 1 })
        .await
        .expect("enqueue");
    let completed = tokio::time::timeout(Duration::from_secs(5), completed_rx.recv())
        .await
        .expect("wakeup should dispatch without waiting for the poll interval")
        .expect("completion signal");
    assert_eq!(completed, id.as_str());

    let mut transaction = pool.begin().await.expect("postgres transaction");
    let transaction_id = keldstone_jobs::enqueue_in_postgres_transaction(
        &mut transaction,
        DriverJob { value: 2 },
        JobOptions::default(),
    )
    .await
    .expect("transactional enqueue");
    transaction.commit().await.expect("commit");
    let completed = tokio::time::timeout(Duration::from_secs(5), completed_rx.recv())
        .await
        .expect("transactional enqueue should also wake the worker")
        .expect("completion signal");
    assert_eq!(completed, transaction_id.as_str());

    // Kill the dedicated LISTEN connection and enqueue while it is down. The
    // listener must reconnect with backoff and publish a catch-up hint; the
    // one-hour poll interval means polling cannot satisfy this assertion.
    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(listener_pid)
        .fetch_one(&pool)
        .await
        .expect("terminate wakeup listener");
    assert!(terminated, "wakeup listener should have been terminated");
    let reconnect_id = client
        .enqueue(DriverJob { value: 3 })
        .await
        .expect("enqueue while listener reconnects");
    let completed = tokio::time::timeout(Duration::from_secs(5), completed_rx.recv())
        .await
        .expect("reconnected listener should publish a catch-up hint")
        .expect("completion signal");
    assert_eq!(completed, reconnect_id.as_str());

    handle.shutdown().await.expect("shutdown");
    for id in [&id, &transaction_id, &reconnect_id] {
        assert_eq!(
            client
                .get(id)
                .await
                .expect("get")
                .expect("job should exist")
                .status,
            JobStatus::Completed
        );
    }
    client.purge(None).await.expect("purge");
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_backend_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_MYSQL_URL") else {
        return;
    };
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("mysql pool");
    sqlx::query("DROP TABLE IF EXISTS keldstone_jobs")
        .execute(&pool)
        .await
        .expect("drop table");
    keldstone_jobs::setup_mysql(&pool).await.expect("setup");
    let client = JobClient::mysql(pool.clone());
    assert_backend(client.clone()).await;
    let mut transaction = pool.begin().await.expect("mysql transaction");
    let id = keldstone_jobs::enqueue_in_mysql_transaction(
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
