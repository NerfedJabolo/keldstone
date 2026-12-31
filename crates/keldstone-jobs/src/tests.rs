use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{
    Job, JobCancellationToken, JobClient, JobFilter, JobOptions, JobStatus, JobSummary, Worker,
};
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

#[cfg(feature = "sqlite")]
async fn sqlite_jobs_pool() -> sqlx::SqlitePool {
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    crate::setup_sqlite(&pool).await.expect("schema");
    pool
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

async fn enqueue_queue_jobs(
    client: &JobClient,
    queue: &str,
    count: u32,
    max_attempts: u32,
) -> Vec<crate::JobId> {
    let mut ids = Vec::with_capacity(count as usize);
    for value in 0..count {
        ids.push(
            client
                .enqueue_with_options(
                    CountJob { value },
                    JobOptions {
                        queue: queue.to_owned(),
                        max_attempts,
                        ..JobOptions::default()
                    },
                )
                .await
                .expect("enqueue"),
        );
    }
    ids
}

fn register_immediate(worker: Worker<Arc<AtomicUsize>>) -> Worker<Arc<AtomicUsize>> {
    worker.register::<CountJob, _, _>(|context, _job| {
        let executed = Arc::clone(context.state());
        async move {
            executed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })
}

fn queue_rate_worker(
    client: JobClient,
    executions: Arc<AtomicUsize>,
    queue: &str,
    max_jobs: u32,
    interval: Duration,
) -> Worker<Arc<AtomicUsize>> {
    register_immediate(
        Worker::new(client, executions)
            .queues([queue])
            .queue_rate_limit(queue, max_jobs, interval)
            .expect("valid queue rate limit"),
    )
}

fn queue_concurrency_worker(
    client: JobClient,
    executions: Arc<AtomicUsize>,
    queue: &str,
    concurrency: usize,
) -> Worker<Arc<AtomicUsize>> {
    register_immediate(
        Worker::new(client, executions)
            .queues([queue])
            .queue_concurrency(queue, concurrency)
            .expect("valid queue concurrency"),
    )
}

#[derive(Clone)]
struct GatedState {
    gate: Arc<tokio::sync::Semaphore>,
    started: tokio::sync::mpsc::UnboundedSender<String>,
    executed: Arc<AtomicUsize>,
}

fn gated_worker(
    client: JobClient,
    state: GatedState,
    queue: &str,
    queue_concurrency: usize,
) -> Worker<GatedState> {
    Worker::new(client, state)
        .queues([queue])
        .concurrency(4)
        .queue_concurrency(queue, queue_concurrency)
        .expect("valid queue concurrency")
        .register::<CountJob, _, _>(|context, _job| {
            let state = context.state().clone();
            let id = context.job_id().to_owned();
            async move {
                let _ = state.started.send(id);
                state.executed.fetch_add(1, Ordering::SeqCst);
                let _permit = state
                    .gate
                    .acquire()
                    .await
                    .map_err(|_| std::io::Error::other("gate closed"))?;
                Ok(())
            }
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
async fn memory_multibyte_failure_messages_are_bounded() {
    let client = JobClient::memory();
    let worker =
        Worker::new(client.clone(), ()).register::<SlowJob, _, _>(|_context, _job| async move {
            Err(std::io::Error::other(format!("a{}", "é".repeat(1024))).into())
        });
    let id = client
        .enqueue_with_options(
            SlowJob,
            JobOptions {
                max_attempts: 1,
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue");
    assert!(worker.run_once().await.expect("run"));
    let failed = status(&client, &id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let last_error = failed.last_error.expect("failure message");
    assert_eq!(last_error.len(), 2047);
    assert!(last_error.is_char_boundary(last_error.len()));
    assert!(last_error.starts_with('a'));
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

async fn assert_lease_is_reclaimed_after_heartbeat_stops(
    client: &JobClient,
    id: &crate::JobId,
    manual: &ManualClock,
) {
    manual.advance(Duration::from_secs(1));
    // A leaked heartbeat renews on its 100 ms interval. Give it more than one
    // interval to extend the lease at the advanced clock.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let probe = Worker::new(client.clone(), ())
        .register::<SlowJob, _, _>(|_context, _job| async move { Ok(()) });
    assert!(
        probe.run_once().await.expect("reclaim expired lease"),
        "the expired lease should be claimable once the heartbeat stops"
    );
    assert_eq!(status(client, id).await.status, JobStatus::Completed);
}

#[tokio::test]
async fn dropping_a_worker_future_stops_the_heartbeat_and_releases_the_lease() {
    let manual = Arc::new(ManualClock::new(
        std::time::UNIX_EPOCH + Duration::from_secs(10),
    ));
    let clock: Arc<dyn Clock> = manual.clone();
    let client = JobClient::memory_with_clock(clock);
    let (started_tx, mut started_rx) =
        tokio::sync::mpsc::unbounded_channel::<JobCancellationToken>();
    let worker = Worker::new(client.clone(), ())
        .lease_duration(Duration::from_millis(100))
        .register::<SlowJob, _, _>(move |context, _job| {
            let started_tx = started_tx.clone();
            let cancellation = context.cancellation_token().clone();
            async move {
                let _ = started_tx.send(cancellation);
                std::future::pending::<()>().await;
                Ok(())
            }
        });
    let id = client
        .enqueue_with_options(
            SlowJob,
            JobOptions {
                max_attempts: 2,
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue");
    let task = tokio::spawn(async move { worker.run_once().await });
    let cancellation = tokio::time::timeout(Duration::from_secs(2), started_rx.recv())
        .await
        .expect("handler should start")
        .expect("cancellation token");
    task.abort();
    assert!(
        task.await
            .expect_err("worker task should be cancelled")
            .is_cancelled()
    );
    assert!(
        cancellation.is_cancelled(),
        "dropping the worker future should cancel the handler token"
    );
    assert_lease_is_reclaimed_after_heartbeat_stops(&client, &id, &manual).await;
}

#[tokio::test]
async fn panicking_handler_stops_the_heartbeat_and_releases_the_lease() {
    let manual = Arc::new(ManualClock::new(
        std::time::UNIX_EPOCH + Duration::from_secs(10),
    ));
    let clock: Arc<dyn Clock> = manual.clone();
    let client = JobClient::memory_with_clock(clock);
    let worker = Worker::new(client.clone(), ())
        .lease_duration(Duration::from_millis(100))
        .register::<SlowJob, _, _>(|_context, _job| async move {
            panic!("test handler panic");
        });
    let id = client
        .enqueue_with_options(
            SlowJob,
            JobOptions {
                max_attempts: 2,
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue");
    let result = tokio::spawn(async move { worker.run_once().await }).await;
    assert!(result.expect_err("worker task should panic").is_panic());
    assert_lease_is_reclaimed_after_heartbeat_stops(&client, &id, &manual).await;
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

#[test]
fn queue_controls_reject_invalid_values() {
    let client = JobClient::memory();
    let worker = || Worker::new(client.clone(), ());

    let error = worker()
        .queue_concurrency("  ", 1)
        .err()
        .expect("empty queue name must be rejected");
    assert_eq!(
        error.to_string(),
        "queue name for a queue limit must not be empty"
    );
    let error = worker()
        .queue_concurrency("q".repeat(256), 1)
        .err()
        .expect("oversized queue name must be rejected");
    assert_eq!(
        error.to_string(),
        "queue name for a queue limit must be at most 255 bytes"
    );
    let error = worker()
        .queue_concurrency("emails", 0)
        .err()
        .expect("zero queue concurrency must be rejected");
    assert_eq!(
        error.to_string(),
        "queue concurrency for queue \"emails\" must be at least 1"
    );
    if let Ok(too_large) = usize::try_from(u64::from(u32::MAX) + 1) {
        let error = worker()
            .queue_concurrency("q", too_large)
            .err()
            .expect("oversized queue concurrency must be rejected");
        assert_eq!(
            error.to_string(),
            "queue concurrency for queue \"q\" is too large"
        );
    }
    let error = worker()
        .queue_rate_limit("q", 0, Duration::from_secs(1))
        .err()
        .expect("zero job rate must be rejected");
    assert_eq!(
        error.to_string(),
        "queue rate limit for queue \"q\" must allow at least 1 job"
    );
    let error = worker()
        .queue_rate_limit("q", 1, Duration::ZERO)
        .err()
        .expect("zero rate interval must be rejected");
    assert_eq!(
        error.to_string(),
        "queue rate limit interval for queue \"q\" must be at least 1 millisecond"
    );
    let error = worker()
        .queue_rate_limit("q", 1, Duration::from_nanos(1))
        .err()
        .expect("sub-millisecond rate interval must be rejected");
    assert_eq!(
        error.to_string(),
        "queue rate limit interval for queue \"q\" must be at least 1 millisecond"
    );
    let error = worker()
        .queue_rate_limit("q", 1, Duration::MAX)
        .err()
        .expect("oversized rate interval must be rejected");
    assert_eq!(
        error.to_string(),
        "queue rate limit interval for queue \"q\" is too large"
    );

    assert!(
        worker()
            .queue_concurrency(
                "q".repeat(255),
                usize::try_from(u32::MAX).expect("u32 fits usize"),
            )
            .is_ok()
    );
    assert!(
        worker()
            .queue_rate_limit("q", u32::MAX, Duration::from_millis(1))
            .is_ok()
    );
}

#[tokio::test]
async fn memory_queue_concurrency_limit_is_shared_across_workers() {
    let client = JobClient::memory();
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let executed = Arc::new(AtomicUsize::new(0));
    let state = GatedState {
        gate,
        started: started_tx,
        executed: Arc::clone(&executed),
    };
    let ids = enqueue_queue_jobs(&client, "limited", 2, 1).await;
    let other_ids = enqueue_queue_jobs(&client, "other", 1, 1).await;
    let blocker = gated_worker(client.clone(), state.clone(), "limited", 1);
    let task = tokio::spawn(async move { blocker.run_once().await });

    let started = tokio::time::timeout(Duration::from_secs(2), started_rx.recv())
        .await
        .expect("blocked job should start")
        .expect("started signal");
    assert!(ids.iter().any(|id| id.as_str() == started));

    let probe = queue_concurrency_worker(client.clone(), Arc::clone(&executed), "limited", 1);
    assert!(
        !probe
            .run_once()
            .await
            .expect("queue concurrency blocks another worker")
    );
    let other_worker = Worker::new(client.clone(), Arc::new(AtomicUsize::new(0)))
        .queues(["limited", "other"])
        .queue_concurrency("limited", 1)
        .expect("valid queue concurrency")
        .register::<CountJob, _, _>(|_context, _job| async move { Ok(()) });
    assert!(
        other_worker
            .run_once()
            .await
            .expect("a limited queue must not block another queue")
    );
    assert_eq!(
        status(&client, &other_ids[0]).await.status,
        JobStatus::Completed
    );

    state.gate.add_permits(1);
    assert!(task.await.expect("blocker task").expect("blocker run_once"));
    assert!(
        probe
            .run_once()
            .await
            .expect("queue concurrency releases another worker")
    );
    assert_eq!(executed.load(Ordering::SeqCst), 2);
    for id in &ids {
        assert_eq!(status(&client, id).await.status, JobStatus::Completed);
    }
}

#[tokio::test]
async fn memory_queue_concurrency_wakes_a_waiting_worker_when_a_slot_frees() {
    let client = JobClient::memory();
    let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let state = GatedState {
        gate: Arc::new(tokio::sync::Semaphore::new(0)),
        started: started_tx,
        executed: Arc::new(AtomicUsize::new(0)),
    };
    let ids = enqueue_queue_jobs(&client, "limited", 2, 1).await;
    let worker = gated_worker(client.clone(), state.clone(), "limited", 1)
        .poll_interval(Duration::from_secs(3600));
    let handle = worker.spawn_until(std::future::pending());

    let first = tokio::time::timeout(Duration::from_secs(2), started_rx.recv())
        .await
        .expect("first job should start")
        .expect("started signal");
    state.gate.add_permits(1);
    let second = tokio::time::timeout(Duration::from_secs(2), started_rx.recv())
        .await
        .expect(
            "a freed queue slot should start the next job without waiting for the poll interval",
        )
        .expect("started signal");
    assert_ne!(first, second);
    state.gate.add_permits(1);

    handle.shutdown().await.expect("shutdown");
    assert_eq!(state.executed.load(Ordering::SeqCst), 2);
    for id in &ids {
        assert_eq!(status(&client, id).await.status, JobStatus::Completed);
    }
}

#[tokio::test]
async fn memory_queue_rate_limit_is_shared_and_uses_the_injected_clock() {
    let manual = Arc::new(ManualClock::new(
        std::time::UNIX_EPOCH + Duration::from_secs(5),
    ));
    let clock: Arc<dyn Clock> = manual.clone();
    let client = JobClient::memory_with_clock(clock);
    let executed = Arc::new(AtomicUsize::new(0));
    let ids = enqueue_queue_jobs(&client, "rate", 3, 1).await;
    let first_worker = queue_rate_worker(
        client.clone(),
        Arc::clone(&executed),
        "rate",
        2,
        Duration::from_secs(10),
    );
    let second_worker = queue_rate_worker(
        client.clone(),
        Arc::clone(&executed),
        "rate",
        2,
        Duration::from_secs(10),
    );

    assert!(first_worker.run_once().await.expect("first start"));
    assert!(first_worker.run_once().await.expect("second start"));
    assert!(
        !second_worker
            .run_once()
            .await
            .expect("the shared window blocks another worker")
    );
    manual.advance(Duration::from_secs(4));
    assert!(
        !second_worker
            .run_once()
            .await
            .expect("the fixed window is still open at 9 seconds")
    );
    manual.advance(Duration::from_secs(1));
    assert!(
        second_worker
            .run_once()
            .await
            .expect("the window resets at the 10 second boundary")
    );
    assert_eq!(executed.load(Ordering::SeqCst), 3);
    for id in &ids {
        assert_eq!(status(&client, id).await.status, JobStatus::Completed);
    }
}

#[tokio::test]
async fn memory_queue_rate_limit_counts_retry_starts() {
    let manual = Arc::new(ManualClock::new(
        std::time::UNIX_EPOCH + Duration::from_secs(5),
    ));
    let clock: Arc<dyn Clock> = manual.clone();
    let client = JobClient::memory_with_clock(clock);
    let attempts = Arc::new(AtomicUsize::new(0));
    let worker = Worker::new(client.clone(), Arc::clone(&attempts))
        .queues(["retry"])
        .queue_rate_limit("retry", 1, Duration::from_secs(10))
        .expect("valid queue rate limit")
        .register::<CountJob, _, _>(|context, _job| {
            let attempts = Arc::clone(context.state());
            async move {
                if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(std::io::Error::other("retry once").into());
                }
                Ok(())
            }
        });
    let id = client
        .enqueue_with_options(
            CountJob { value: 1 },
            JobOptions {
                queue: "retry".to_owned(),
                max_attempts: 2,
                retry_backoff: Duration::ZERO,
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue");

    assert!(worker.run_once().await.expect("first attempt"));
    assert_eq!(status(&client, &id).await.status, JobStatus::Queued);
    assert!(
        !worker
            .run_once()
            .await
            .expect("the retry start is rate limited")
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    manual.advance(Duration::from_secs(10));
    assert!(worker.run_once().await.expect("retry after the window"));
    assert_eq!(status(&client, &id).await.status, JobStatus::Completed);
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn memory_queue_rate_limit_does_not_starve_other_queues() {
    let manual = Arc::new(ManualClock::new(
        std::time::UNIX_EPOCH + Duration::from_secs(5),
    ));
    let clock: Arc<dyn Clock> = manual.clone();
    let client = JobClient::memory_with_clock(clock);
    let executed = Arc::new(AtomicUsize::new(0));
    let worker = register_immediate(
        Worker::new(client.clone(), Arc::clone(&executed))
            .queues(["a", "b"])
            .queue_rate_limit("a", 1, Duration::from_secs(10))
            .expect("valid queue rate limit"),
    );
    let a_jobs = [
        client
            .enqueue_with_options(
                CountJob { value: 1 },
                JobOptions {
                    queue: "a".to_owned(),
                    priority: 10,
                    max_attempts: 1,
                    ..JobOptions::default()
                },
            )
            .await
            .expect("enqueue a"),
        client
            .enqueue_with_options(
                CountJob { value: 2 },
                JobOptions {
                    queue: "a".to_owned(),
                    priority: 10,
                    max_attempts: 1,
                    ..JobOptions::default()
                },
            )
            .await
            .expect("enqueue a"),
    ];
    let b_id = client
        .enqueue_with_options(
            CountJob { value: 3 },
            JobOptions {
                queue: "b".to_owned(),
                max_attempts: 1,
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue b");
    let c_id = client
        .enqueue_with_options(
            CountJob { value: 4 },
            JobOptions {
                queue: "c".to_owned(),
                max_attempts: 1,
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue c");

    assert!(worker.run_once().await.expect("first a start"));
    let completed_a = {
        let mut completed = 0;
        for id in &a_jobs {
            if status(&client, id).await.status == JobStatus::Completed {
                completed += 1;
            }
        }
        completed
    };
    assert_eq!(completed_a, 1);
    assert_eq!(status(&client, &b_id).await.status, JobStatus::Queued);

    assert!(
        worker
            .run_once()
            .await
            .expect("queue b is claimed while queue a is rate limited")
    );
    assert_eq!(status(&client, &b_id).await.status, JobStatus::Completed);
    assert!(
        !worker
            .run_once()
            .await
            .expect("both a and b are unavailable")
    );
    assert_eq!(status(&client, &c_id).await.status, JobStatus::Queued);

    manual.advance(Duration::from_secs(10));
    assert!(
        worker
            .run_once()
            .await
            .expect("the remaining a job runs after the window resets")
    );
    for id in &a_jobs {
        assert_eq!(status(&client, id).await.status, JobStatus::Completed);
    }
    assert_eq!(status(&client, &c_id).await.status, JobStatus::Queued);
    assert_eq!(executed.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn memory_queue_rate_limit_polls_after_the_injected_clock_advances() {
    let manual = Arc::new(ManualClock::new(
        std::time::UNIX_EPOCH + Duration::from_secs(5),
    ));
    let clock: Arc<dyn Clock> = manual.clone();
    let client = JobClient::memory_with_clock(clock);
    let (completed_tx, mut completed_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let worker = Worker::new(client.clone(), completed_tx)
        .queues(["rate"])
        .queue_rate_limit("rate", 1, Duration::from_secs(10))
        .expect("valid queue rate limit")
        .poll_interval(Duration::from_millis(1))
        .register::<CountJob, _, _>(|context, _job| {
            let completed = context.state().clone();
            let id = context.job_id().to_owned();
            async move {
                let _ = completed.send(id);
                Ok(())
            }
        });
    let ids = enqueue_queue_jobs(&client, "rate", 2, 1).await;
    let handle = worker.spawn_until(std::future::pending());

    let first = tokio::time::timeout(Duration::from_secs(2), completed_rx.recv())
        .await
        .expect("first job should complete")
        .expect("completion signal");
    manual.advance(Duration::from_secs(10));
    let second = tokio::time::timeout(Duration::from_secs(2), completed_rx.recv())
        .await
        .expect("the poll loop should observe the reset window")
        .expect("completion signal");
    assert_ne!(first, second);

    handle.shutdown().await.expect("shutdown");
    for id in &ids {
        assert_eq!(status(&client, id).await.status, JobStatus::Completed);
    }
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
async fn sqlite_multibyte_failure_messages_are_bounded() {
    let pool = sqlite_jobs_pool().await;
    let client = JobClient::sqlite(pool);
    let worker =
        Worker::new(client.clone(), ()).register::<SlowJob, _, _>(|_context, _job| async move {
            Err(std::io::Error::other(format!("a{}", "é".repeat(1024))).into())
        });
    let id = client
        .enqueue_with_options(
            SlowJob,
            JobOptions {
                max_attempts: 1,
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue");
    assert!(worker.run_once().await.expect("run"));
    let failed = status(&client, &id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let last_error = failed.last_error.expect("failure message");
    assert_eq!(last_error.len(), 2047);
    assert!(last_error.is_char_boundary(last_error.len()));
    assert!(last_error.starts_with('a'));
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

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_transaction_enqueue_with_clock_uses_the_injected_clock() {
    use crate::enqueue_in_sqlite_transaction_with_clock;
    use std::time::UNIX_EPOCH;

    for (label, epoch) in [
        ("2020-01-01T00:00:00Z", 1_577_836_800_u64),
        ("2040-01-01T00:00:00Z", 2_208_988_800_u64),
    ] {
        let manual = Arc::new(ManualClock::new(UNIX_EPOCH + Duration::from_secs(epoch)));
        let clock: Arc<dyn Clock> = manual.clone();
        let start = manual.now();
        let pool = sqlite_jobs_pool().await;
        let client = JobClient::sqlite_with_clock(pool.clone(), Arc::clone(&clock));
        let executed = Arc::new(AtomicUsize::new(0));
        let worker = Worker::new(client.clone(), Arc::clone(&executed)).register::<CountJob, _, _>(
            |context, _job| {
                let executed = Arc::clone(context.state());
                async move {
                    executed.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            },
        );

        let mut transaction = pool.begin().await.expect("begin");
        let id = enqueue_in_sqlite_transaction_with_clock(
            &mut transaction,
            CountJob { value: 1 },
            JobOptions {
                delay: Some(Duration::from_secs(30)),
                max_attempts: 1,
                ..JobOptions::default()
            },
            client.clock(),
        )
        .await
        .expect("enqueue in transaction");
        transaction.commit().await.expect("commit");

        let queued = status(&client, &id).await;
        assert_eq!(queued.created_at, start, "epoch {label}");
        assert_eq!(
            queued.run_at,
            start + Duration::from_secs(30),
            "epoch {label}"
        );

        assert!(
            !worker.run_once().await.expect("claim before due"),
            "epoch {label}"
        );
        manual.advance(Duration::from_secs(29));
        assert!(
            !worker.run_once().await.expect("claim one second early"),
            "epoch {label}"
        );
        manual.advance(Duration::from_secs(1));
        assert!(
            worker.run_once().await.expect("claim at due time"),
            "the transactional enqueue ignored the injected clock at epoch {label}"
        );
        assert_eq!(executed.load(Ordering::SeqCst), 1, "epoch {label}");
        assert_eq!(
            status(&client, &id).await.status,
            JobStatus::Completed,
            "epoch {label}"
        );
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_transaction_enqueue_with_clock_governs_unique_windows() {
    use crate::enqueue_in_sqlite_transaction_with_clock;
    use std::time::UNIX_EPOCH;

    let manual = Arc::new(ManualClock::new(
        UNIX_EPOCH + Duration::from_secs(1_577_836_800),
    ));
    let clock: Arc<dyn Clock> = manual.clone();
    let pool = sqlite_jobs_pool().await;
    let client = JobClient::sqlite_with_clock(pool.clone(), Arc::clone(&clock));
    let worker = Worker::new(client.clone(), ())
        .register::<CountJob, _, _>(|_context, _job| async move { Ok(()) });
    let options = || JobOptions {
        max_attempts: 1,
        unique_key: Some("account-42".to_owned()),
        unique_for: Some(Duration::from_secs(60)),
        ..JobOptions::default()
    };

    let mut transaction = pool.begin().await.expect("begin");
    let first = enqueue_in_sqlite_transaction_with_clock(
        &mut transaction,
        CountJob { value: 1 },
        options(),
        client.clock(),
    )
    .await
    .expect("enqueue unique job");
    transaction.commit().await.expect("commit");
    assert!(worker.run_once().await.expect("complete first job"));
    assert_eq!(status(&client, &first).await.status, JobStatus::Completed);

    manual.advance(Duration::from_secs(30));
    let mut transaction = pool.begin().await.expect("begin");
    let duplicate = enqueue_in_sqlite_transaction_with_clock(
        &mut transaction,
        CountJob { value: 2 },
        options(),
        client.clock(),
    )
    .await
    .expect("enqueue duplicate");
    transaction.commit().await.expect("commit");
    assert_eq!(
        duplicate, first,
        "the unique window should still deduplicate on the injected clock"
    );

    manual.advance(Duration::from_secs(31));
    let mut transaction = pool.begin().await.expect("begin");
    let third = enqueue_in_sqlite_transaction_with_clock(
        &mut transaction,
        CountJob { value: 3 },
        options(),
        client.clock(),
    )
    .await
    .expect("enqueue after unique window");
    transaction.commit().await.expect("commit");
    assert_ne!(
        third, first,
        "the unique window should expire on the injected clock"
    );
    let third_summary = status(&client, &third).await;
    assert_eq!(third_summary.created_at, manual.now());
    assert_eq!(third_summary.run_at, manual.now());
    assert_eq!(
        client.list(JobFilter::default()).await.expect("list").len(),
        2
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_transaction_enqueue_with_clock_retries_on_the_injected_clock() {
    use crate::enqueue_in_sqlite_transaction_with_clock;
    use std::time::UNIX_EPOCH;

    let manual = Arc::new(ManualClock::new(
        UNIX_EPOCH + Duration::from_secs(1_577_836_800),
    ));
    let clock: Arc<dyn Clock> = manual.clone();
    let pool = sqlite_jobs_pool().await;
    let client = JobClient::sqlite_with_clock(pool.clone(), Arc::clone(&clock));
    let attempts = Arc::new(AtomicUsize::new(0));
    let worker = Worker::new(client.clone(), Arc::clone(&attempts)).register::<CountJob, _, _>(
        |context, _job| {
            let attempts = Arc::clone(context.state());
            async move {
                if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(std::io::Error::other("retry once").into());
                }
                Ok(())
            }
        },
    );

    let mut transaction = pool.begin().await.expect("begin");
    let id = enqueue_in_sqlite_transaction_with_clock(
        &mut transaction,
        CountJob { value: 1 },
        JobOptions {
            max_attempts: 2,
            retry_backoff: Duration::from_secs(10),
            ..JobOptions::default()
        },
        client.clock(),
    )
    .await
    .expect("enqueue retrying job");
    transaction.commit().await.expect("commit");

    assert!(worker.run_once().await.expect("first attempt"));
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(status(&client, &id).await.status, JobStatus::Queued);
    manual.advance(Duration::from_secs(9));
    assert!(
        !worker.run_once().await.expect("retry one second early"),
        "the retry backoff should use the injected clock"
    );
    manual.advance(Duration::from_secs(1));
    assert!(worker.run_once().await.expect("retry at due time"));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(status(&client, &id).await.status, JobStatus::Completed);
}

#[cfg(all(feature = "sqlite", feature = "outbox"))]
#[tokio::test]
async fn sqlite_outbox_transaction_enqueue_with_clock_uses_the_injected_clock() {
    use crate::{OutboxRegistry, enqueue_sqlite_transaction_with_clock};
    use std::time::UNIX_EPOCH;

    for (label, epoch) in [
        ("2020-01-01T00:00:00Z", 1_577_836_800_u64),
        ("2040-01-01T00:00:00Z", 2_208_988_800_u64),
    ] {
        let manual = Arc::new(ManualClock::new(UNIX_EPOCH + Duration::from_secs(epoch)));
        let clock: Arc<dyn Clock> = manual.clone();
        let start = manual.now();
        let pool = sqlite_jobs_pool().await;
        let client = JobClient::sqlite_with_clock(pool.clone(), Arc::clone(&clock));
        let seen = Arc::new(AtomicUsize::new(0));
        let registry = OutboxRegistry::<Arc<AtomicUsize>>::new()
            .register::<CountJob, _, _>("count_job", |context, job| {
                let seen = Arc::clone(context.state());
                async move {
                    assert_eq!(job.value, 7);
                    seen.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            })
            .expect("register outbox handler");
        let worker = registry.mount(Worker::new(client.clone(), Arc::clone(&seen)));

        let mut transaction = pool.begin().await.expect("begin");
        let id = enqueue_sqlite_transaction_with_clock(
            &mut transaction,
            "count_job",
            &CountJob { value: 7 },
            JobOptions {
                max_attempts: 1,
                ..JobOptions::default()
            },
            client.clock(),
        )
        .await
        .expect("enqueue outbox event");
        transaction.commit().await.expect("commit");

        let queued = status(&client, &id).await;
        assert_eq!(queued.created_at, start, "epoch {label}");
        assert_eq!(queued.run_at, start, "epoch {label}");
        assert!(
            worker.run_once().await.expect("run outbox job"),
            "the outbox transactional enqueue ignored the injected clock at epoch {label}"
        );
        assert_eq!(seen.load(Ordering::SeqCst), 1, "epoch {label}");
        assert_eq!(
            status(&client, &id).await.status,
            JobStatus::Completed,
            "epoch {label}"
        );
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_queue_rate_limit_is_shared_across_clients() {
    use crate::setup_sqlite;
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    setup_sqlite(&pool).await.expect("schema");
    let manual = Arc::new(ManualClock::new(
        std::time::UNIX_EPOCH + Duration::from_secs(5),
    ));
    let clock: Arc<dyn Clock> = manual.clone();
    let first_client = JobClient::sqlite_with_clock(pool.clone(), Arc::clone(&clock));
    let second_client = JobClient::sqlite_with_clock(pool.clone(), clock);
    let executed = Arc::new(AtomicUsize::new(0));
    let ids = enqueue_queue_jobs(&first_client, "rate", 3, 1).await;
    let first_worker = queue_rate_worker(
        first_client.clone(),
        Arc::clone(&executed),
        "rate",
        2,
        Duration::from_secs(10),
    );
    let second_worker = queue_rate_worker(
        second_client.clone(),
        Arc::clone(&executed),
        "rate",
        2,
        Duration::from_secs(10),
    );

    assert!(first_worker.run_once().await.expect("first start"));
    assert!(first_worker.run_once().await.expect("second start"));
    assert!(
        !second_worker
            .run_once()
            .await
            .expect("the shared SQLite window blocks another client")
    );
    manual.advance(Duration::from_secs(4));
    assert!(
        !second_worker
            .run_once()
            .await
            .expect("the fixed window is still open at 9 seconds")
    );
    manual.advance(Duration::from_secs(1));
    assert!(
        second_worker
            .run_once()
            .await
            .expect("the window resets at the 10 second boundary")
    );
    assert_eq!(executed.load(Ordering::SeqCst), 3);
    for id in &ids {
        assert_eq!(status(&first_client, id).await.status, JobStatus::Completed);
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_queue_concurrency_limit_is_shared_across_clients() {
    use crate::setup_sqlite;
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    setup_sqlite(&pool).await.expect("schema");
    let first_client = JobClient::sqlite(pool.clone());
    let second_client = JobClient::sqlite(pool);
    let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let state = GatedState {
        gate: Arc::new(tokio::sync::Semaphore::new(0)),
        started: started_tx,
        executed: Arc::new(AtomicUsize::new(0)),
    };
    let ids = enqueue_queue_jobs(&first_client, "limited", 2, 1).await;
    let blocker = gated_worker(first_client.clone(), state.clone(), "limited", 1);
    let task = tokio::spawn(async move { blocker.run_once().await });

    let started = tokio::time::timeout(Duration::from_secs(2), started_rx.recv())
        .await
        .expect("blocked job should start")
        .expect("started signal");
    assert!(ids.iter().any(|id| id.as_str() == started));

    let probe = queue_concurrency_worker(second_client, Arc::clone(&state.executed), "limited", 1);
    assert!(
        !probe
            .run_once()
            .await
            .expect("SQLite queue concurrency blocks another client")
    );

    state.gate.add_permits(1);
    assert!(task.await.expect("blocker task").expect("blocker run_once"));
    assert!(
        probe
            .run_once()
            .await
            .expect("SQLite queue concurrency releases another client")
    );
    assert_eq!(state.executed.load(Ordering::SeqCst), 2);
    for id in &ids {
        assert_eq!(status(&first_client, id).await.status, JobStatus::Completed);
    }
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

#[cfg(feature = "cron")]
#[tokio::test]
async fn scheduler_uses_the_injected_clock_for_due_slots() {
    use crate::Scheduler;
    use keldstone_clock::{Clock, ManualClock};
    use std::time::{Duration, UNIX_EPOCH};

    let manual = Arc::new(ManualClock::new(UNIX_EPOCH + Duration::from_secs(1)));
    let clock: Arc<dyn Clock> = manual.clone();
    let client = JobClient::memory_with_clock(Arc::clone(&clock));
    let mut scheduler = Scheduler::new(client).with_clock(clock);
    scheduler
        .register::<CountJob>("tick", "0 * * * * *", CountJob { value: 1 })
        .expect("valid schedule");
    assert_eq!(scheduler.run_due().await.expect("poll"), 0);
    manual.advance(Duration::from_secs(60));
    assert_eq!(scheduler.run_due().await.expect("due"), 1);
    assert_eq!(scheduler.run_due().await.expect("already handled"), 0);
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
