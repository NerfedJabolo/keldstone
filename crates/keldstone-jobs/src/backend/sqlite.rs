//! SQLite job persistence using the workspace SQLx family.

use std::sync::Arc;

use sqlx::sqlite::{SqlitePool, SqliteRow};
use sqlx::{Row, Sqlite, Transaction};
use tokio::sync::Mutex;

use crate::backend::{BackendFuture, ClaimRequest, ClaimedJob, FailRequest, JobBackend, NewJob};
use crate::client::{prepare_new_job, prepare_new_job_with_clock};
use crate::error::JobError;
use crate::limits::rate_count_in_window;
use crate::schema::{
    SQLITE_JOBS_INDEX_SQL, SQLITE_JOBS_QUEUE_STATE_TABLE_SQL, SQLITE_JOBS_TABLE_SQL,
};
use crate::util::now_millis_with;
use crate::util::time_from_millis;
use crate::{Job, JobFilter, JobId, JobOptions, JobStatus, JobSummary};
use keldstone_clock::Clock;

/// Create the SQLite jobs schema.
pub async fn setup_sqlite(pool: &SqlitePool) -> Result<(), JobError> {
    sqlx::query(SQLITE_JOBS_TABLE_SQL)
        .execute(pool)
        .await
        .map_err(|error| sql_error("setup", error))?;
    sqlx::query(SQLITE_JOBS_INDEX_SQL)
        .execute(pool)
        .await
        .map_err(|error| sql_error("setup index", error))?;
    for statement in [
        "ALTER TABLE keldstone_jobs ADD COLUMN trace_parent TEXT",
        "ALTER TABLE keldstone_jobs ADD COLUMN trace_state TEXT",
    ] {
        let _ = sqlx::query(statement).execute(pool).await;
    }
    sqlx::query(SQLITE_JOBS_QUEUE_STATE_TABLE_SQL)
        .execute(pool)
        .await
        .map_err(|error| sql_error("setup queue state", error))?;
    Ok(())
}

#[derive(Clone)]
pub(crate) struct SqliteBackend {
    pool: SqlitePool,
    // Serializes claim/enqueue transactions inside this process. SQLite still
    // provides file-level locking across processes.
    transaction: Arc<Mutex<()>>,
    clock: Arc<dyn Clock>,
}

impl SqliteBackend {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self::with_clock(pool, Arc::new(keldstone_clock::SystemClock::new()))
    }

    pub(crate) fn with_clock(pool: SqlitePool, clock: Arc<dyn Clock>) -> Self {
        Self {
            pool,
            transaction: Arc::new(Mutex::new(())),
            clock,
        }
    }

    fn now(&self) -> i64 {
        now_millis_with(self.clock.as_ref())
    }
}

impl JobBackend for SqliteBackend {
    fn enqueue<'a>(&'a self, job: NewJob) -> BackendFuture<'a, JobId> {
        Box::pin(async move {
            let _guard = self.transaction.lock().await;
            let mut transaction = self
                .pool
                .begin()
                .await
                .map_err(|error| sql_error("enqueue", error))?;
            let id = insert_in_transaction(&mut transaction, &job, self.now()).await?;
            transaction
                .commit()
                .await
                .map_err(|error| sql_error("enqueue commit", error))?;
            Ok(id)
        })
    }

    fn claim<'a>(&'a self, request: ClaimRequest) -> BackendFuture<'a, Option<ClaimedJob>> {
        Box::pin(async move {
            if request.queues.is_empty() {
                return Ok(None);
            }
            let _guard = self.transaction.lock().await;
            let now = self.now();
            let mut transaction = self
                .pool
                .begin_with("BEGIN IMMEDIATE")
                .await
                .map_err(|error| sql_error("claim", error))?;

            sqlx::query(
                "UPDATE keldstone_jobs SET status = 'failed', finished_at = ?, last_error = 'worker lease expired', \
                 worker_id = NULL, lease_until = NULL, \
                 retain_until = CASE WHEN retention_ms IS NULL THEN NULL ELSE ? + retention_ms END \
                 WHERE status = 'running' AND lease_until IS NOT NULL AND lease_until <= ? \
                 AND attempts >= max_attempts",
            )
            .bind(now)
            .bind(now)
            .bind(now)
            .execute(&mut *transaction)
            .await
            .map_err(|error| sql_error("claim expired terminal", error))?;

            sqlx::query(
                "UPDATE keldstone_jobs SET status = 'queued', run_at = ?, last_error = 'worker lease expired', \
                 worker_id = NULL, lease_until = NULL \
                 WHERE status = 'running' AND lease_until IS NOT NULL AND lease_until <= ? \
                 AND attempts < max_attempts",
            )
            .bind(now)
            .bind(now)
            .execute(&mut *transaction)
            .await
            .map_err(|error| sql_error("claim expired retry", error))?;

            let mut allowed_queues = Vec::with_capacity(request.queues.len());
            for queue in &request.queues {
                let mut allowed = true;
                if let Some(limit) = request.limits.for_queue(queue) {
                    if let Some(concurrency) = limit.concurrency {
                        let running = sqlx::query_scalar::<_, i64>(
                            "SELECT COUNT(*) FROM keldstone_jobs \
                             WHERE status = 'running' AND queue = ?",
                        )
                        .bind(queue)
                        .fetch_one(&mut *transaction)
                        .await
                        .map_err(|error| sql_error("claim queue concurrency", error))?;
                        if u64::try_from(running).unwrap_or(u64::MAX) >= u64::from(concurrency) {
                            allowed = false;
                        }
                    }
                    if allowed && let Some(rate) = limit.rate {
                        let row = sqlx::query(
                            "SELECT rate_window_start, rate_window_ms, rate_count \
                             FROM keldstone_jobs_queue_state WHERE queue = ?",
                        )
                        .bind(queue)
                        .fetch_optional(&mut *transaction)
                        .await
                        .map_err(|error| sql_error("claim rate state", error))?;
                        let (window_start, window_ms, count) = match row {
                            Some(row) => (
                                row.try_get::<i64, _>(0)
                                    .map_err(|error| sql_error("claim rate start", error))?,
                                row.try_get::<i64, _>(1)
                                    .map_err(|error| sql_error("claim rate window", error))?,
                                row.try_get::<i64, _>(2)
                                    .map_err(|error| sql_error("claim rate count", error))?,
                            ),
                            None => (0, 0, 0),
                        };
                        let count = rate_count_in_window(window_start, window_ms, count, rate, now);
                        if count >= i64::from(rate.max_jobs) {
                            allowed = false;
                        }
                    }
                }
                if allowed {
                    allowed_queues.push(queue.clone());
                }
            }
            if allowed_queues.is_empty() {
                transaction
                    .commit()
                    .await
                    .map_err(|error| sql_error("claim limited commit", error))?;
                return Ok(None);
            }

            let placeholders = std::iter::repeat_n("?", allowed_queues.len())
                .collect::<Vec<_>>()
                .join(", ");
            let select_sql = format!(
                "SELECT id FROM keldstone_jobs WHERE status = 'queued' AND run_at <= ? \
                 AND queue IN ({placeholders}) \
                 ORDER BY priority DESC, run_at ASC, id ASC LIMIT 1"
            );
            let mut select =
                sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(select_sql.as_str())).bind(now);
            for queue in &allowed_queues {
                select = select.bind(queue);
            }
            let candidate = select
                .fetch_optional(&mut *transaction)
                .await
                .map_err(|error| sql_error("claim select", error))?;
            let Some(id) = candidate else {
                transaction
                    .commit()
                    .await
                    .map_err(|error| sql_error("claim empty commit", error))?;
                return Ok(None);
            };

            let changed = sqlx::query(
                "UPDATE keldstone_jobs SET status = 'running', attempts = attempts + 1, \
                 worker_id = ?, lease_until = ? WHERE id = ? AND status = 'queued'",
            )
            .bind(&request.worker_id)
            .bind(now + request.lease_ms.max(1))
            .bind(&id)
            .execute(&mut *transaction)
            .await
            .map_err(|error| sql_error("claim mark running", error))?;
            if changed.rows_affected() == 0 {
                transaction
                    .commit()
                    .await
                    .map_err(|error| sql_error("claim lost commit", error))?;
                return Ok(None);
            }

            let row = sqlx::query(
                "SELECT id, name, queue, payload, trace_parent, trace_state, attempts, max_attempts, retry_backoff_ms, timeout_ms \
                 FROM keldstone_jobs WHERE id = ?",
            )
            .bind(&id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|error| sql_error("claim fetch", error))?;
            let claimed = ClaimedJob {
                id: row
                    .try_get("id")
                    .map_err(|error| sql_error("claim decode id", error))?,
                name: row
                    .try_get("name")
                    .map_err(|error| sql_error("claim decode name", error))?,
                queue: row
                    .try_get("queue")
                    .map_err(|error| sql_error("claim decode queue", error))?,
                payload: row
                    .try_get("payload")
                    .map_err(|error| sql_error("claim decode payload", error))?,
                trace_parent: row
                    .try_get("trace_parent")
                    .map_err(|error| sql_error("claim decode trace_parent", error))?,
                trace_state: row
                    .try_get("trace_state")
                    .map_err(|error| sql_error("claim decode trace_state", error))?,
                attempts: u32::try_from(
                    row.try_get::<i64, _>("attempts")
                        .map_err(|error| sql_error("claim decode attempts", error))?,
                )
                .unwrap_or(u32::MAX),
                max_attempts: u32::try_from(
                    row.try_get::<i64, _>("max_attempts")
                        .map_err(|error| sql_error("claim decode max attempts", error))?,
                )
                .unwrap_or(u32::MAX),
                retry_backoff_ms: row
                    .try_get("retry_backoff_ms")
                    .map_err(|error| sql_error("claim decode backoff", error))?,
                timeout_ms: row
                    .try_get("timeout_ms")
                    .map_err(|error| sql_error("claim decode timeout", error))?,
            };
            if let Some(rate) = request
                .limits
                .for_queue(&claimed.queue)
                .and_then(|limit| limit.rate)
            {
                let row = sqlx::query(
                    "SELECT rate_window_start, rate_window_ms, rate_count \
                     FROM keldstone_jobs_queue_state WHERE queue = ?",
                )
                .bind(&claimed.queue)
                .fetch_optional(&mut *transaction)
                .await
                .map_err(|error| sql_error("claim rate update lookup", error))?;
                let (window_start, window_ms, count) = match row {
                    Some(row) => (
                        row.try_get::<i64, _>(0)
                            .map_err(|error| sql_error("claim rate update start", error))?,
                        row.try_get::<i64, _>(1)
                            .map_err(|error| sql_error("claim rate update window", error))?,
                        row.try_get::<i64, _>(2)
                            .map_err(|error| sql_error("claim rate update count", error))?,
                    ),
                    None => (0, 0, 0),
                };
                let count = rate_count_in_window(window_start, window_ms, count, rate, now);
                sqlx::query(
                    "INSERT INTO keldstone_jobs_queue_state \
                     (queue, rate_window_start, rate_window_ms, rate_count) \
                     VALUES (?, ?, ?, ?) \
                     ON CONFLICT(queue) DO UPDATE SET \
                     rate_window_start = excluded.rate_window_start, \
                     rate_window_ms = excluded.rate_window_ms, \
                     rate_count = excluded.rate_count",
                )
                .bind(&claimed.queue)
                .bind(rate.window_start(now))
                .bind(rate.interval_ms)
                .bind(count + 1)
                .execute(&mut *transaction)
                .await
                .map_err(|error| sql_error("claim rate update", error))?;
            }
            transaction
                .commit()
                .await
                .map_err(|error| sql_error("claim commit", error))?;
            Ok(Some(claimed))
        })
    }

    fn complete<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let now = self.now();
            sqlx::query(
                "UPDATE keldstone_jobs SET status = 'completed', finished_at = ?, worker_id = NULL, \
                 lease_until = NULL, last_error = NULL, \
                 retain_until = CASE WHEN retention_ms IS NULL THEN NULL ELSE ? + retention_ms END \
                 WHERE id = ? AND status = 'running'",
            )
            .bind(now)
            .bind(now)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|error| sql_error("complete", error))?;
            Ok(())
        })
    }

    fn fail<'a>(&'a self, id: &'a str, failure: FailRequest) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let now = self.now();
            let retry = i64::from(failure.retry);
            let next_run = now + failure.delay_ms.max(0);
            sqlx::query(
                "UPDATE keldstone_jobs SET \
                 last_error = ?, \
                 status = CASE WHEN ? != 0 AND attempts < max_attempts THEN 'queued' ELSE 'failed' END, \
                 run_at = CASE WHEN ? != 0 AND attempts < max_attempts THEN ? ELSE run_at END, \
                 worker_id = NULL, lease_until = NULL, \
                 finished_at = CASE WHEN ? != 0 AND attempts < max_attempts THEN NULL ELSE ? END, \
                 retain_until = CASE \
                     WHEN ? != 0 AND attempts < max_attempts THEN NULL \
                     WHEN retention_ms IS NULL THEN NULL \
                     ELSE ? + retention_ms END \
                 WHERE id = ? AND status = 'running'",
            )
            .bind(truncate_error(failure.error))
            .bind(retry)
            .bind(retry)
            .bind(next_run)
            .bind(retry)
            .bind(now)
            .bind(retry)
            .bind(now)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|error| sql_error("fail", error))?;
            Ok(())
        })
    }

    fn heartbeat<'a>(
        &'a self,
        id: &'a str,
        worker_id: &'a str,
        lease_ms: i64,
    ) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            sqlx::query(
                "UPDATE keldstone_jobs SET lease_until = ? \
                 WHERE id = ? AND worker_id = ? AND status = 'running'",
            )
            .bind(self.now() + lease_ms.max(1))
            .bind(id)
            .bind(worker_id)
            .execute(&self.pool)
            .await
            .map_err(|error| sql_error("heartbeat", error))?;
            Ok(())
        })
    }

    fn get<'a>(&'a self, id: &'a str) -> BackendFuture<'a, Option<JobSummary>> {
        Box::pin(async move {
            let row = sqlx::query(
                "SELECT id, name, queue, status, priority, attempts, max_attempts, \
                 created_at, run_at, finished_at, last_error FROM keldstone_jobs WHERE id = ?",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| sql_error("get", error))?;
            row.as_ref().map(summary_from_row).transpose()
        })
    }

    fn list<'a>(&'a self, filter: JobFilter) -> BackendFuture<'a, Vec<JobSummary>> {
        Box::pin(async move {
            let limit = filter.limit.unwrap_or(100).clamp(1, 500);
            let mut sql = String::from(
                "SELECT id, name, queue, status, priority, attempts, max_attempts, \
                 created_at, run_at, finished_at, last_error FROM keldstone_jobs WHERE 1 = 1",
            );
            if filter.queue.is_some() {
                sql.push_str(" AND queue = ?");
            }
            if filter.status.is_some() {
                sql.push_str(" AND status = ?");
            }
            sql.push_str(" ORDER BY created_at ASC, id ASC LIMIT ?");
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
            if let Some(queue) = &filter.queue {
                query = query.bind(queue);
            }
            if let Some(status) = filter.status {
                query = query.bind(status.as_str());
            }
            let rows = query
                .bind(i64::try_from(limit).unwrap_or(100))
                .fetch_all(&self.pool)
                .await
                .map_err(|error| sql_error("list", error))?;
            rows.iter().map(summary_from_row).collect()
        })
    }

    fn retry<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let now = self.now();
            let result = sqlx::query(
                "UPDATE keldstone_jobs SET status = 'queued', attempts = 0, run_at = ?, \
                 worker_id = NULL, lease_until = NULL, last_error = NULL, \
                 finished_at = NULL, retain_until = NULL \
                 WHERE id = ? AND status IN ('completed', 'failed', 'cancelled')",
            )
            .bind(now)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|error| sql_error("retry", error))?;
            if result.rows_affected() == 0 {
                let exists = sqlx::query_scalar::<_, String>(
                    "SELECT status FROM keldstone_jobs WHERE id = ?",
                )
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| sql_error("retry status", error))?;
                return match exists {
                    Some(_) => Err(JobError::new("only terminal jobs can be retried")),
                    None => Err(JobError::new("job not found")),
                };
            }
            Ok(())
        })
    }

    fn cancel<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let now = self.now();
            let result = sqlx::query(
                "UPDATE keldstone_jobs SET status = 'cancelled', finished_at = ?, \
                 worker_id = NULL, lease_until = NULL, \
                 retain_until = CASE WHEN retention_ms IS NULL THEN NULL ELSE ? + retention_ms END \
                 WHERE id = ? AND status IN ('queued', 'running')",
            )
            .bind(now)
            .bind(now)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|error| sql_error("cancel", error))?;
            if result.rows_affected() == 0 {
                let exists = sqlx::query_scalar::<_, String>(
                    "SELECT status FROM keldstone_jobs WHERE id = ?",
                )
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| sql_error("cancel status", error))?;
                if exists.is_none() {
                    return Err(JobError::new("job not found"));
                }
            }
            Ok(())
        })
    }

    fn purge<'a>(&'a self, before_ms: Option<i64>) -> BackendFuture<'a, u64> {
        Box::pin(async move {
            let result = match before_ms {
                Some(before) => sqlx::query(
                    "DELETE FROM keldstone_jobs WHERE status IN ('completed', 'failed', 'cancelled') \
                     AND finished_at IS NOT NULL AND finished_at < ?",
                )
                .bind(before)
                .execute(&self.pool)
                .await
                .map_err(|error| sql_error("purge", error))?,
                None => sqlx::query(
                    "DELETE FROM keldstone_jobs WHERE status IN ('completed', 'failed', 'cancelled')",
                )
                .execute(&self.pool)
                .await
                .map_err(|error| sql_error("purge", error))?,
            };
            Ok(result.rows_affected())
        })
    }
}

async fn insert_in_transaction(
    transaction: &mut Transaction<'_, Sqlite>,
    job: &NewJob,
    now: i64,
) -> Result<JobId, JobError> {
    if let Some(unique_key) = &job.unique_key {
        let existing = sqlx::query_scalar::<_, String>(
            "SELECT id FROM keldstone_jobs WHERE unique_key = ? \
             AND (status IN ('queued', 'running') OR (unique_until IS NOT NULL AND unique_until > ?)) \
             ORDER BY created_at ASC LIMIT 1",
        )
        .bind(unique_key)
        .bind(now)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|error| sql_error("enqueue unique lookup", error))?;
        if let Some(existing) = existing {
            return Ok(JobId::from(existing));
        }
    }
    sqlx::query(
        "INSERT INTO keldstone_jobs \
         (id, name, queue, payload, trace_parent, trace_state, priority, status, run_at, attempts, max_attempts, \
          retry_backoff_ms, timeout_ms, unique_key, unique_until, worker_id, lease_until, \
          last_error, created_at, finished_at, retention_ms, retain_until) \
         VALUES (?, ?, ?, ?, ?, ?, ?, 'queued', ?, 0, ?, ?, ?, ?, ?, NULL, NULL, NULL, ?, NULL, ?, NULL)",
    )
    .bind(&job.id)
    .bind(&job.name)
    .bind(&job.queue)
    .bind(&job.payload)
    .bind(&job.trace_parent)
    .bind(&job.trace_state)
    .bind(job.priority)
    .bind(job.run_at_ms)
    .bind(job.max_attempts)
    .bind(job.retry_backoff_ms)
    .bind(job.timeout_ms)
    .bind(&job.unique_key)
    .bind(job.unique_until_ms)
    .bind(job.created_at_ms)
    .bind(job.retention_ms)
    .execute(&mut **transaction)
    .await
    .map_err(|error| sql_error("enqueue insert", error))?;
    Ok(JobId::from(job.id.clone()))
}

/// Enqueue a job inside an existing SQLite transaction.
///
/// The caller owns commit/rollback. The job and application state can commit
/// together; the unique lookup and insert use the same transaction.
///
/// This helper uses the system clock for job timestamps and unique-window
/// checks. Use [`enqueue_in_sqlite_transaction_with_clock`] to supply the
/// clock shared by the `JobClient` and worker.
pub async fn enqueue_in_sqlite_transaction<J: Job>(
    transaction: &mut Transaction<'_, Sqlite>,
    job: J,
    options: JobOptions,
) -> Result<JobId, JobError> {
    let job = prepare_new_job(job, options, crate::client::DEFAULT_MAX_PAYLOAD_BYTES)?;
    let now = job.created_at_ms;
    insert_in_transaction(transaction, &job, now).await
}

/// Enqueue a job inside an existing SQLite transaction using an explicit clock.
///
/// This is the clock-aware counterpart of [`enqueue_in_sqlite_transaction`].
/// The caller owns commit/rollback. The job and application state can commit
/// together; the unique lookup and insert use the same transaction. The
/// supplied `clock` determines `created_at`, `run_at`, and unique-window
/// checks, so pass the same clock as the `JobClient`/worker (for example
/// [`JobClient::clock`](crate::JobClient::clock)). The original helper keeps
/// its system-clock default.
pub async fn enqueue_in_sqlite_transaction_with_clock<J: Job>(
    transaction: &mut Transaction<'_, Sqlite>,
    job: J,
    options: JobOptions,
    clock: Arc<dyn Clock>,
) -> Result<JobId, JobError> {
    let job = prepare_new_job_with_clock(
        job,
        options,
        crate::client::DEFAULT_MAX_PAYLOAD_BYTES,
        clock.as_ref(),
    )?;
    let now = job.created_at_ms;
    insert_in_transaction(transaction, &job, now).await
}

fn summary_from_row(row: &SqliteRow) -> Result<JobSummary, JobError> {
    let status = row
        .try_get::<String, _>("status")
        .map_err(|error| sql_error("decode status", error))?;
    Ok(JobSummary {
        id: JobId::from(
            row.try_get::<String, _>("id")
                .map_err(|error| sql_error("decode id", error))?,
        ),
        name: row
            .try_get("name")
            .map_err(|error| sql_error("decode name", error))?,
        queue: row
            .try_get("queue")
            .map_err(|error| sql_error("decode queue", error))?,
        status: JobStatus::parse(&status).ok_or_else(|| JobError::new("invalid job status"))?,
        priority: row
            .try_get("priority")
            .map_err(|error| sql_error("decode priority", error))?,
        attempts: u32::try_from(
            row.try_get::<i64, _>("attempts")
                .map_err(|error| sql_error("decode attempts", error))?,
        )
        .unwrap_or(u32::MAX),
        max_attempts: u32::try_from(
            row.try_get::<i64, _>("max_attempts")
                .map_err(|error| sql_error("decode max attempts", error))?,
        )
        .unwrap_or(u32::MAX),
        created_at: time_from_millis(
            row.try_get("created_at")
                .map_err(|error| sql_error("decode created", error))?,
        ),
        run_at: time_from_millis(
            row.try_get("run_at")
                .map_err(|error| sql_error("decode run_at", error))?,
        ),
        finished_at: row
            .try_get::<Option<i64>, _>("finished_at")
            .map_err(|error| sql_error("decode finished", error))?
            .map(time_from_millis),
        last_error: row
            .try_get("last_error")
            .map_err(|error| sql_error("decode error", error))?,
    })
}

fn truncate_error(mut error: String) -> String {
    if error.len() > 2048 {
        error.truncate(2048);
    }
    error
}

fn sql_error(operation: &str, error: sqlx::Error) -> JobError {
    JobError::new(format!(
        "sqlite jobs backend failed during {operation}: {error}"
    ))
}

#[allow(dead_code)]
fn _assert_transaction_type(_transaction: &mut Transaction<'_, Sqlite>) {}
