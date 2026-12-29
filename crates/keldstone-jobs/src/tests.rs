use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Job, JobClient, JobFilter, JobOptions, JobStatus, JobSummary, Worker};
use keldstone_clock::{Clock, ManualClock};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CountJob {
    value: u32,
}

impl Job for CountJob {
    const NAME: &'static str = "count_job";
}

#[derive(Debug, Serialize, Deserialize)]
struct SlowJob;

impl Job for SlowJob {
    const NAME: &'static str = "slow_job";
}

#[derive(Debug, Serialize, Deserialize)]
struct UnhandledJob;

impl Job for UnhandledJob {
    const NAME: &'static str = "unhandled_job";
}

fn options(max_attempts: u32) -> JobOptions {
    JobOptions {
        max_attempts,
        retry_backoff: Duration::from_millis(1),
        ..JobOptions::default()
    }
}

async fn status(client: &JobClient, id: &crate::JobId) -> JobSummary {
    client
        .get(id)
        .await
        .expect("job lookup")
        .expect("job should exist")
}

fn register_count(worker: Worker<Arc<AtomicUsize>>) -> Worker<Arc<AtomicUsize>> {
    worker.register::<CountJob, _, _>(|context, job| async move {
        let count = context.state();
        let attempt = count.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 && job.value > 0 {
            return Err(std::io::Error::other("retry once").into());
        }
        Ok(())
    })
}

#[tokio::test]
async fn memory_worker_retries_then_completes() {
    let client = JobClient::memory();
    let attempts = Arc::new(AtomicUsize::new(0));
    let worker = register_count(Worker::new(client.clone(), Arc::clone(&attempts)))
        .poll_interval(Duration::from_millis(1));

    let id = client
        .enqueue_with_options(CountJob { value: 1 }, options(2))
        .await
        .expect("enqueue");
    assert!(worker.run_once().await.expect("first run"));
    assert_eq!(status(&client, &id).await.status, JobStatus::Queued);

    tokio::time::sleep(Duration::from_millis(5)).await;
    assert!(worker.run_once().await.expect("second run"));
    let finished = status(&client, &id).await;
    assert_eq!(finished.status, JobStatus::Completed);
    assert_eq!(finished.attempts, 2);
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(finished.last_error.is_none());
}

#[tokio::test]
async fn memory_wakeup_dispatches_before_a_long_poll_interval() {
    let client = JobClient::memory();
    let (completed_tx, mut completed_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let worker = Worker::new(client.clone(), completed_tx.clone())
        .register::<CountJob, _, _>(|context, _job| async move {
            let _ = context.state().send(context.job_id().to_owned());
            Ok(())
        })
        .poll_interval(Duration::from_secs(3600))
        .wakeups(true);
    let handle = worker.spawn_until(std::future::pending());
    // Let the worker finish its initial empty claim and enter the idle wait.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let id = client
        .enqueue(CountJob { value: 1 })
        .await
        .expect("enqueue");
    let completed = tokio::time::timeout(Duration::from_secs(2), completed_rx.recv())
        .await
        .expect("wakeup should dispatch without waiting for the poll interval")
        .expect("completion signal");
    assert_eq!(completed, id.as_str());

    handle.shutdown().await.expect("shutdown");
    assert_eq!(status(&client, &id).await.status, JobStatus::Completed);
}

#[tokio::test]
async fn memory_worker_polls_by_default_when_wakeups_are_disabled() {
    let client = JobClient::memory();
    let (completed_tx, mut completed_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let worker = Worker::new(client.clone(), completed_tx.clone())
        .register::<CountJob, _, _>(|context, _job| async move {
            let _ = context.state().send(context.job_id().to_owned());
            Ok(())
        })
        .poll_interval(Duration::from_millis(5));
    let handle = worker.spawn_until(std::future::pending());

    let id = client
        .enqueue(CountJob { value: 1 })
        .await
        .expect("enqueue");
    let completed = tokio::time::timeout(Duration::from_secs(2), completed_rx.recv())
        .await
        .expect("polling should dispatch the job")
        .expect("completion signal");
    assert_eq!(completed, id.as_str());

    handle.shutdown().await.expect("shutdown");
    assert_eq!(status(&client, &id).await.status, JobStatus::Completed);
}

#[tokio::test]
async fn memory_wakeup_respects_queue_filtering() {
    let client = JobClient::memory();
    let (completed_tx, mut completed_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let worker = Worker::new(client.clone(), completed_tx.clone())
        .queues(["alpha"])
        .register::<CountJob, _, _>(|context, _job| async move {
            let _ = context.state().send(context.job_id().to_owned());
            Ok(())
        })
        .poll_interval(Duration::from_secs(3600))
        .wakeups(true);
    let handle = worker.spawn_until(std::future::pending());
    tokio::time::sleep(Duration::from_millis(50)).await;

    let beta = client
        .enqueue_with_options(
            CountJob { value: 1 },
            JobOptions {
                queue: "beta".to_owned(),
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue beta");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), completed_rx.recv())
            .await
            .is_err(),
        "a wakeup must not bypass the worker queue filter"
    );
    assert_eq!(status(&client, &beta).await.status, JobStatus::Queued);

    let alpha = client
        .enqueue_with_options(
            CountJob { value: 2 },
            JobOptions {
                queue: "alpha".to_owned(),
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue alpha");
    let completed = tokio::time::timeout(Duration::from_secs(2), completed_rx.recv())
        .await
        .expect("the matching queue should wake promptly")
        .expect("completion signal");
    assert_eq!(completed, alpha.as_str());
    assert_eq!(status(&client, &beta).await.status, JobStatus::Queued);

    handle.shutdown().await.expect("shutdown");
    assert_eq!(status(&client, &alpha).await.status, JobStatus::Completed);
    assert_eq!(status(&client, &beta).await.status, JobStatus::Queued);
}

#[tokio::test]
async fn worker_shutdown_while_waiting_for_wakeups_is_prompt() {
    let client = JobClient::memory();
    let worker = Worker::new(client, ())
        .poll_interval(Duration::from_secs(3600))
        .wakeups(true);
    let handle = worker.spawn_until(std::future::pending());
    tokio::time::sleep(Duration::from_millis(50)).await;

    tokio::time::timeout(Duration::from_secs(2), handle.shutdown())
        .await
        .expect("shutdown must not wait for the poll interval")
        .expect("worker shutdown");
}

#[tokio::test]
async fn memory_wakeups_do_not_duplicate_or_lose_jobs_across_workers() {
    let client = JobClient::memory();
    let (completed_tx, mut completed_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut handles = Vec::new();
    for _ in 0..3 {
        let worker = Worker::new(client.clone(), completed_tx.clone())
            .register::<CountJob, _, _>(|context, _job| async move {
                tokio::time::sleep(Duration::from_millis(5)).await;
                let _ = context.state().send(context.job_id().to_owned());
                Ok(())
            })
            .concurrency(4)
            .poll_interval(Duration::from_secs(3600))
            .wakeups(true);
        handles.push(worker.spawn_until(std::future::pending()));
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    let jobs = 24;
    let mut ids = Vec::with_capacity(jobs);
    for value in 0..jobs {
        ids.push(
            client
                .enqueue(CountJob {
                    value: value as u32,
                })
                .await
                .expect("enqueue"),
        );
    }

    let mut completed = HashSet::new();
    for _ in 0..jobs {
        let id = tokio::time::timeout(Duration::from_secs(5), completed_rx.recv())
            .await
            .expect("all jobs should dispatch promptly")
            .expect("completion signal");
        assert!(completed.insert(id), "a job ran more than once");
    }

    for handle in handles {
        handle.shutdown().await.expect("shutdown");
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(100), completed_rx.recv())
            .await
            .is_err(),
        "no job should run again after all workers drain"
    );
    for id in &ids {
        assert_eq!(status(&client, id).await.status, JobStatus::Completed);
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_polls_jobs_when_wakeups_are_requested() {
    use crate::setup_sqlite;
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    setup_sqlite(&pool).await.expect("schema");
    let client = JobClient::sqlite(pool);
    let (completed_tx, mut completed_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let worker = Worker::new(client.clone(), completed_tx.clone())
        .register::<CountJob, _, _>(|context, _job| async move {
            let _ = context.state().send(context.job_id().to_owned());
            Ok(())
        })
        .poll_interval(Duration::from_millis(5))
        // SQLite has no wakeup capability; this must fall back to polling.
        .wakeups(true);
    let handle = worker.spawn_until(std::future::pending());

    let jobs = 4;
    let mut ids = Vec::with_capacity(jobs);
    for value in 0..jobs {
        ids.push(
            client
                .enqueue(CountJob {
                    value: value as u32,
                })
                .await
                .expect("enqueue"),
        );
    }

    let mut completed = HashSet::new();
    for _ in 0..jobs {
        let id = tokio::time::timeout(Duration::from_secs(2), completed_rx.recv())
            .await
            .expect("polling should dispatch every job")
            .expect("completion signal");
        assert!(completed.insert(id), "a job ran more than once");
    }
    handle.shutdown().await.expect("shutdown");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), completed_rx.recv())
            .await
            .is_err(),
        "no job should run again after the worker drains"
    );
    for id in &ids {
        assert_eq!(status(&client, id).await.status, JobStatus::Completed);
    }
}

#[tokio::test]
async fn memory_worker_exhausts_retries_and_admin_retry_requeues() {
    let client = JobClient::memory();
    let attempts = Arc::new(AtomicUsize::new(0));
    let worker = Worker::new(client.clone(), Arc::clone(&attempts)).register::<CountJob, _, _>(
        |_context, _job| async move { Err(std::io::Error::other("always fails").into()) },
    );

    let id = client
        .enqueue_with_options(CountJob { value: 0 }, options(1))
        .await
        .expect("enqueue");
    assert!(worker.run_once().await.expect("run"));
    let failed = status(&client, &id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(failed.last_error.as_deref(), Some("always fails"));

    client.retry(&id).await.expect("admin retry");
    assert_eq!(status(&client, &id).await.status, JobStatus::Queued);
}

#[tokio::test]
async fn memory_unique_jobs_are_deduplicated_while_active() {
    let client = JobClient::memory();
    let unique = JobOptions {
        unique_key: Some("welcome:u_1".to_owned()),
        ..JobOptions::default()
    };
    let first = client
        .enqueue_with_options(CountJob { value: 1 }, unique.clone())
        .await
        .expect("first");
    let duplicate = client
        .enqueue_with_options(CountJob { value: 1 }, unique.clone())
        .await
        .expect("duplicate");
    assert_eq!(first, duplicate);

    client.cancel(&first).await.expect("cancel");
    let replacement = client
        .enqueue_with_options(CountJob { value: 1 }, unique)
        .await
        .expect("replacement");
    assert_ne!(first, replacement);
}

#[tokio::test]
async fn memory_delayed_jobs_wait_until_due() {
    let client = JobClient::memory();
    let worker = Worker::new(client.clone(), ())
        .register::<CountJob, _, _>(|_context, _job| async move { Ok(()) });
    let delayed = JobOptions {
        delay: Some(Duration::from_millis(25)),
        ..JobOptions::default()
    };
    let id = client
        .enqueue_with_options(CountJob { value: 1 }, delayed)
        .await
        .expect("enqueue");
    assert!(!worker.run_once().await.expect("early run"));
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(worker.run_once().await.expect("due run"));
    assert_eq!(status(&client, &id).await.status, JobStatus::Completed);
}

#[tokio::test]
async fn memory_unknown_jobs_fail_permanently_without_traces() {
    let client = JobClient::memory();
    let worker = Worker::new(client.clone(), ());
    let id = client.enqueue(UnhandledJob).await.expect("enqueue");
    assert!(worker.run_once().await.expect("run"));
    let failed = status(&client, &id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert!(
        failed
            .last_error
            .as_deref()
            .is_some_and(|message| message.contains("no handler registered"))
    );
}

#[tokio::test]
async fn memory_timeout_cancels_handler_and_fails() {
    let client = JobClient::memory();
    let worker =
        Worker::new(client.clone(), ()).register::<SlowJob, _, _>(|context, _job| async move {
            context.cancellation_token().cancelled().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok(())
        });
    let id = client
        .enqueue_with_options(
            SlowJob,
            JobOptions {
                timeout: Some(Duration::from_millis(10)),
                max_attempts: 1,
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue");
    assert!(worker.run_once().await.expect("run"));
    let failed = status(&client, &id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(failed.last_error.as_deref(), Some("job timed out"));
}

#[tokio::test]
async fn memory_admin_list_cancel_and_purge() {
    let client = JobClient::memory();
    let id = client
        .enqueue(CountJob { value: 1 })
        .await
        .expect("enqueue");
    let listed = client
        .list(JobFilter {
            queue: Some("default".to_owned()),
            status: None,
            limit: Some(10),
        })
        .await
        .expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);

    client.cancel(&id).await.expect("cancel");
    assert_eq!(status(&client, &id).await.status, JobStatus::Cancelled);
    assert_eq!(client.purge(None).await.expect("purge"), 1);
    assert!(client.get(&id).await.expect("get").is_none());
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_worker_completes_and_admin_lists() {
    use crate::setup_sqlite;
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    setup_sqlite(&pool).await.expect("schema");
    let client = JobClient::sqlite(pool);
    let worker = Worker::new(client.clone(), ())
        .register::<CountJob, _, _>(|_context, _job| async move { Ok(()) });

    let id = client
        .enqueue(CountJob { value: 1 })
        .await
        .expect("enqueue");
    assert!(worker.run_once().await.expect("run"));
    let finished = status(&client, &id).await;
    assert_eq!(finished.status, JobStatus::Completed);
    let listed = client
        .list(JobFilter {
            status: Some(JobStatus::Completed),
            ..JobFilter::default()
        })
        .await
        .expect("list");
    assert_eq!(listed.len(), 1);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_transaction_enqueue_commits_and_rolls_back_with_caller() {
    use sqlx::sqlite::SqlitePoolOptions;

    use crate::{enqueue_in_sqlite_transaction, setup_sqlite};

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    setup_sqlite(&pool).await.expect("schema");
    let client = JobClient::sqlite(pool.clone());

    let mut transaction = pool.begin().await.expect("begin");
    let committed = enqueue_in_sqlite_transaction(
        &mut transaction,
        CountJob { value: 1 },
        JobOptions::default(),
    )
    .await
    .expect("enqueue in transaction");
    transaction.commit().await.expect("commit");
    assert!(client.get(&committed).await.expect("get").is_some());

    let mut transaction = pool.begin().await.expect("begin");
    let rolled_back = enqueue_in_sqlite_transaction(
        &mut transaction,
        CountJob { value: 2 },
        JobOptions::default(),
    )
    .await
    .expect("enqueue in transaction");
    transaction.rollback().await.expect("rollback");
    assert!(client.get(&rolled_back).await.expect("get").is_none());
}

#[cfg(feature = "cron")]
#[tokio::test]
async fn scheduler_validates_names_and_expressions() {
    use crate::Scheduler;

    let mut scheduler = Scheduler::new(JobClient::memory());
    scheduler
        .register::<CountJob>("welcome", "0 * * * * *", CountJob { value: 1 })
        .expect("valid schedule");
    assert!(
        scheduler
            .register::<CountJob>("welcome", "0 * * * * *", CountJob { value: 1 })
            .is_err()
    );
    assert!(
        scheduler
            .register::<CountJob>("bad", "not a cron", CountJob { value: 1 })
            .is_err()
    );
}

#[tokio::test]
async fn manual_clock_controls_delayed_jobs() {
    let manual = Arc::new(ManualClock::unix_epoch());
    let clock: Arc<dyn Clock> = manual.clone();
    let client = JobClient::memory_with_clock(clock);
    let worker = Worker::new(client.clone(), ())
        .register::<CountJob, _, _>(|_ctx, _job| async move { Ok(()) });
    client
        .enqueue_with_options(
            CountJob { value: 1 },
            JobOptions {
                delay: Some(Duration::from_secs(5)),
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue");
    assert!(!worker.run_once().await.expect("poll"));
    manual.advance(Duration::from_secs(6));
    assert!(worker.run_once().await.expect("poll after advance"));
}
