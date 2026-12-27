//! Generic SQLx-backed job storage for PostgreSQL and MySQL.

use std::sync::Arc;

use sqlx::{Database as SqlxDatabase, Pool, Row, Transaction};
use tokio::sync::Mutex;

use crate::backend::{BackendFuture, ClaimRequest, ClaimedJob, FailRequest, JobBackend, NewJob};
use crate::client::{DEFAULT_MAX_PAYLOAD_BYTES, prepare_new_job};
use crate::error::JobError;
use crate::util::{now_millis, time_from_millis};
use crate::{Job, JobFilter, JobId, JobOptions, JobStatus, JobSummary};

/// PostgreSQL jobs DDL.
#[cfg(feature = "postgres")]
pub const POSTGRES_JOBS_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS rustify_jobs (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    queue VARCHAR(255) NOT NULL,
    payload TEXT NOT NULL,
    priority BIGINT NOT NULL,
    status VARCHAR(16) NOT NULL,
    run_at BIGINT NOT NULL,
    attempts BIGINT NOT NULL,
    max_attempts BIGINT NOT NULL,
    retry_backoff_ms BIGINT NOT NULL,
    timeout_ms BIGINT,
    unique_key VARCHAR(255),
    unique_until BIGINT,
    worker_id VARCHAR(255),
    lease_until BIGINT,
    last_error TEXT,
    created_at BIGINT NOT NULL,
    finished_at BIGINT,
    retention_ms BIGINT,
    retain_until BIGINT
)
"#;

/// PostgreSQL jobs index.
#[cfg(feature = "postgres")]
pub const POSTGRES_JOBS_INDEX_SQL: &str = r#"
CREATE INDEX IF NOT EXISTS rustify_jobs_claim
ON rustify_jobs (status, queue, priority DESC, run_at, id)
"#;

/// MySQL jobs DDL (including the claim index).
#[cfg(feature = "mysql")]
pub const MYSQL_JOBS_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS rustify_jobs (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    queue VARCHAR(255) NOT NULL,
    payload LONGTEXT NOT NULL,
    priority BIGINT NOT NULL,
    status VARCHAR(16) NOT NULL,
    run_at BIGINT NOT NULL,
    attempts BIGINT NOT NULL,
    max_attempts BIGINT NOT NULL,
    retry_backoff_ms BIGINT NOT NULL,
    timeout_ms BIGINT,
    unique_key VARCHAR(255),
    unique_until BIGINT,
    worker_id VARCHAR(255),
    lease_until BIGINT,
    last_error TEXT,
    created_at BIGINT NOT NULL,
    finished_at BIGINT,
    retention_ms BIGINT,
    retain_until BIGINT,
    INDEX rustify_jobs_claim (status, queue, priority, run_at, id)
)
"#;

#[derive(Clone)]
pub(crate) struct SqlxBackend<DB>
where
    DB: SqlxDatabase,
{
    pool: Pool<DB>,
    transaction: Arc<Mutex<()>>,
}

pub(crate) trait RowsAffected {
    fn affected(&self) -> u64;
}

#[cfg(feature = "postgres")]
impl RowsAffected for sqlx::postgres::PgQueryResult {
    fn affected(&self) -> u64 {
        self.rows_affected()
    }
}

#[cfg(feature = "mysql")]
impl RowsAffected for sqlx::mysql::MySqlQueryResult {
    fn affected(&self) -> u64 {
        self.rows_affected()
    }
}

impl<DB> SqlxBackend<DB>
where
    DB: SqlxDatabase,
{
    pub(crate) fn new(pool: Pool<DB>) -> Self {
        Self {
            pool,
            transaction: Arc::new(Mutex::new(())),
        }
    }
}

#[cfg(feature = "postgres")]
/// Create the PostgreSQL jobs schema.
pub async fn setup_postgres(pool: &sqlx::PgPool) -> Result<(), JobError> {
    sqlx::query(POSTGRES_JOBS_TABLE_SQL)
        .execute(pool)
        .await
        .map_err(|error| sql_error("postgres setup", error))?;
    sqlx::query(POSTGRES_JOBS_INDEX_SQL)
        .execute(pool)
        .await
        .map_err(|error| sql_error("postgres setup index", error))?;
    Ok(())
}

#[cfg(feature = "mysql")]
/// Create the MySQL jobs schema.
pub async fn setup_mysql(pool: &sqlx::MySqlPool) -> Result<(), JobError> {
    sqlx::query(MYSQL_JOBS_TABLE_SQL)
        .execute(pool)
        .await
        .map_err(|error| sql_error("mysql setup", error))?;
    Ok(())
}

impl<DB> JobBackend for SqlxBackend<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    for<'q> <DB as SqlxDatabase>::Arguments<'q>: sqlx::IntoArguments<'q, DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<i64>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<String>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
    <DB as SqlxDatabase>::QueryResult: RowsAffected,
{
    fn enqueue<'a>(&'a self, job: NewJob) -> BackendFuture<'a, JobId> {
        Box::pin(async move {
            let _guard = self.transaction.lock().await;
            let mut transaction = self
                .pool
                .begin()
                .await
                .map_err(|error| sql_error("enqueue", error))?;
            let id = insert_in_transaction::<DB>(&mut transaction, &job).await?;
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
            let now = now_millis();
            let mut transaction = self
                .pool
                .begin()
                .await
                .map_err(|error| sql_error("claim", error))?;
            let terminal = query::<DB>(
                "UPDATE rustify_jobs SET status = 'failed', finished_at = ?, last_error = 'worker lease expired', \
                 worker_id = NULL, lease_until = NULL, \
                 retain_until = CASE WHEN retention_ms IS NULL THEN NULL ELSE ? + retention_ms END \
                 WHERE status = 'running' AND lease_until IS NOT NULL AND lease_until <= ? \
                 AND attempts >= max_attempts",
            );
            sqlx::query::<DB>(&terminal)
                .bind(now)
                .bind(now)
                .bind(now)
                .execute(&mut *transaction)
                .await
                .map_err(|error| sql_error("claim expired terminal", error))?;
            let retry = query::<DB>(
                "UPDATE rustify_jobs SET status = 'queued', run_at = ?, last_error = 'worker lease expired', \
                 worker_id = NULL, lease_until = NULL \
                 WHERE status = 'running' AND lease_until IS NOT NULL AND lease_until <= ? \
                 AND attempts < max_attempts",
            );
            sqlx::query::<DB>(&retry)
                .bind(now)
                .bind(now)
                .execute(&mut *transaction)
                .await
                .map_err(|error| sql_error("claim expired retry", error))?;
            let mut select = String::from(
                "SELECT id FROM rustify_jobs WHERE status = 'queued' AND run_at <= ? AND queue IN (",
            );
            for index in 0..request.queues.len() {
                if index > 0 {
                    select.push_str(", ");
                }
                select.push('?');
            }
            select.push_str(") ORDER BY priority DESC, run_at ASC, id ASC LIMIT 1");
            let select = convert_placeholders::<DB>(&select);
            let mut select_query = sqlx::query_scalar::<DB, String>(&select).bind(now);
            for queue in &request.queues {
                select_query = select_query.bind(queue.clone());
            }
            let candidate = select_query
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
            let mark = query::<DB>(
                "UPDATE rustify_jobs SET status = 'running', attempts = attempts + 1, \
                 worker_id = ?, lease_until = ? WHERE id = ? AND status = 'queued'",
            );
            let changed = sqlx::query::<DB>(&mark)
                .bind(request.worker_id.clone())
                .bind(now + request.lease_ms.max(1))
                .bind(id.clone())
                .execute(&mut *transaction)
                .await
                .map_err(|error| sql_error("claim mark running", error))?;
            if changed.affected() == 0 {
                transaction
                    .commit()
                    .await
                    .map_err(|error| sql_error("claim lost commit", error))?;
                return Ok(None);
            }
            let fetch = query::<DB>(
                "SELECT id, name, queue, payload, attempts, max_attempts, retry_backoff_ms, timeout_ms \
                 FROM rustify_jobs WHERE id = ?",
            );
            let row = sqlx::query::<DB>(&fetch)
                .bind(id)
                .fetch_one(&mut *transaction)
                .await
                .map_err(|error| sql_error("claim fetch", error))?;
            let claimed = ClaimedJob {
                id: row
                    .try_get(0)
                    .map_err(|error| sql_error("claim id", error))?,
                name: row
                    .try_get(1)
                    .map_err(|error| sql_error("claim name", error))?,
                queue: row
                    .try_get(2)
                    .map_err(|error| sql_error("claim queue", error))?,
                payload: row
                    .try_get(3)
                    .map_err(|error| sql_error("claim payload", error))?,
                attempts: u32::try_from(
                    row.try_get::<i64, _>(4)
                        .map_err(|error| sql_error("claim attempts", error))?,
                )
                .unwrap_or(u32::MAX),
                max_attempts: u32::try_from(
                    row.try_get::<i64, _>(5)
                        .map_err(|error| sql_error("claim max attempts", error))?,
                )
                .unwrap_or(u32::MAX),
                retry_backoff_ms: row
                    .try_get(6)
                    .map_err(|error| sql_error("claim backoff", error))?,
                timeout_ms: row
                    .try_get(7)
                    .map_err(|error| sql_error("claim timeout", error))?,
            };
            transaction
                .commit()
                .await
                .map_err(|error| sql_error("claim commit", error))?;
            Ok(Some(claimed))
        })
    }

    fn complete<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let now = now_millis();
            let sql = query::<DB>(
                "UPDATE rustify_jobs SET status = 'completed', finished_at = ?, worker_id = NULL, \
                 lease_until = NULL, last_error = NULL, \
                 retain_until = CASE WHEN retention_ms IS NULL THEN NULL ELSE ? + retention_ms END \
                 WHERE id = ? AND status = 'running'",
            );
            sqlx::query::<DB>(&sql)
                .bind(now)
                .bind(now)
                .bind(id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(|error| sql_error("complete", error))?;
            Ok(())
        })
    }

    fn fail<'a>(&'a self, id: &'a str, failure: FailRequest) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let now = now_millis();
            let retry = i64::from(failure.retry);
            let next_run = now + failure.delay_ms.max(0);
            let sql = query::<DB>(
                "UPDATE rustify_jobs SET \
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
            );
            sqlx::query::<DB>(&sql)
                .bind(truncate_error(failure.error))
                .bind(retry)
                .bind(retry)
                .bind(next_run)
                .bind(retry)
                .bind(now)
                .bind(retry)
                .bind(now)
                .bind(id.to_owned())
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
            let sql = query::<DB>(
                "UPDATE rustify_jobs SET lease_until = ? \
                 WHERE id = ? AND worker_id = ? AND status = 'running'",
            );
            sqlx::query::<DB>(&sql)
                .bind(now_millis() + lease_ms.max(1))
                .bind(id.to_owned())
                .bind(worker_id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(|error| sql_error("heartbeat", error))?;
            Ok(())
        })
    }

    fn get<'a>(&'a self, id: &'a str) -> BackendFuture<'a, Option<JobSummary>> {
        Box::pin(async move {
            let sql = query::<DB>(
                "SELECT id, name, queue, status, priority, attempts, max_attempts, \
                 created_at, run_at, finished_at, last_error FROM rustify_jobs WHERE id = ?",
            );
            let row = sqlx::query::<DB>(&sql)
                .bind(id.to_owned())
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| sql_error("get", error))?;
            row.as_ref().map(summary_from_row::<DB>).transpose()
        })
    }

    fn list<'a>(&'a self, filter: JobFilter) -> BackendFuture<'a, Vec<JobSummary>> {
        Box::pin(async move {
            let limit = filter.limit.unwrap_or(100).clamp(1, 500);
            let mut sql = String::from(
                "SELECT id, name, queue, status, priority, attempts, max_attempts, \
                 created_at, run_at, finished_at, last_error FROM rustify_jobs WHERE 1 = 1",
            );
            if filter.queue.is_some() {
                sql.push_str(" AND queue = ?");
            }
            if filter.status.is_some() {
                sql.push_str(" AND status = ?");
            }
            sql.push_str(" ORDER BY created_at ASC, id ASC LIMIT ?");
            let sql = convert_placeholders::<DB>(&sql);
            let mut list_query = sqlx::query::<DB>(&sql);
            if let Some(queue) = filter.queue {
                list_query = list_query.bind(queue);
            }
            if let Some(status) = filter.status {
                list_query = list_query.bind(status.as_str().to_owned());
            }
            let rows = list_query
                .bind(i64::try_from(limit).unwrap_or(100))
                .fetch_all(&self.pool)
                .await
                .map_err(|error| sql_error("list", error))?;
            rows.iter().map(summary_from_row::<DB>).collect()
        })
    }

    fn retry<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let now = now_millis();
            let sql = query::<DB>(
                "UPDATE rustify_jobs SET status = 'queued', attempts = 0, run_at = ?, \
                 worker_id = NULL, lease_until = NULL, last_error = NULL, \
                 finished_at = NULL, retain_until = NULL \
                 WHERE id = ? AND status IN ('completed', 'failed', 'cancelled')",
            );
            let result = sqlx::query::<DB>(&sql)
                .bind(now)
                .bind(id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(|error| sql_error("retry", error))?;
            if result.affected() == 0 {
                let sql = query::<DB>("SELECT status FROM rustify_jobs WHERE id = ?");
                let exists = sqlx::query_scalar::<DB, String>(&sql)
                    .bind(id.to_owned())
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
            let now = now_millis();
            let sql = query::<DB>(
                "UPDATE rustify_jobs SET status = 'cancelled', finished_at = ?, \
                 worker_id = NULL, lease_until = NULL, \
                 retain_until = CASE WHEN retention_ms IS NULL THEN NULL ELSE ? + retention_ms END \
                 WHERE id = ? AND status IN ('queued', 'running')",
            );
            let result = sqlx::query::<DB>(&sql)
                .bind(now)
                .bind(now)
                .bind(id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(|error| sql_error("cancel", error))?;
            if result.affected() == 0 {
                let sql = query::<DB>("SELECT status FROM rustify_jobs WHERE id = ?");
                let exists = sqlx::query_scalar::<DB, String>(&sql)
                    .bind(id.to_owned())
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
            let sql = if before_ms.is_some() {
                query::<DB>(
                    "DELETE FROM rustify_jobs WHERE status IN ('completed', 'failed', 'cancelled') \
                     AND finished_at IS NOT NULL AND finished_at < ?",
                )
            } else {
                query::<DB>(
                    "DELETE FROM rustify_jobs WHERE status IN ('completed', 'failed', 'cancelled')",
                )
            };
            let result = match before_ms {
                Some(before) => sqlx::query::<DB>(&sql)
                    .bind(before)
                    .execute(&self.pool)
                    .await
                    .map_err(|error| sql_error("purge", error))?,
                None => sqlx::query::<DB>(&sql)
                    .execute(&self.pool)
                    .await
                    .map_err(|error| sql_error("purge", error))?,
            };
            Ok(result.affected())
        })
    }
}

async fn insert_in_transaction<DB>(
    transaction: &mut Transaction<'_, DB>,
    job: &NewJob,
) -> Result<JobId, JobError>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    for<'q> <DB as SqlxDatabase>::Arguments<'q>: sqlx::IntoArguments<'q, DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<i64>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<String>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let now = now_millis();
    if let Some(unique_key) = job.unique_key.clone() {
        let sql = query::<DB>(
            "SELECT id FROM rustify_jobs WHERE unique_key = ? \
             AND (status IN ('queued', 'running') OR (unique_until IS NOT NULL AND unique_until > ?)) \
             ORDER BY created_at ASC LIMIT 1",
        );
        let existing = sqlx::query_scalar::<DB, String>(&sql)
            .bind(unique_key)
            .bind(now)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(|error| sql_error("enqueue unique lookup", error))?;
        if let Some(existing) = existing {
            return Ok(JobId::from(existing));
        }
    }
    let sql = query::<DB>(
        "INSERT INTO rustify_jobs \
         (id, name, queue, payload, priority, status, run_at, attempts, max_attempts, \
          retry_backoff_ms, timeout_ms, unique_key, unique_until, worker_id, lease_until, \
          last_error, created_at, finished_at, retention_ms, retain_until) \
         VALUES (?, ?, ?, ?, ?, 'queued', ?, 0, ?, ?, ?, ?, ?, NULL, NULL, NULL, ?, NULL, ?, NULL)",
    );
    sqlx::query::<DB>(&sql)
        .bind(job.id.clone())
        .bind(job.name.clone())
        .bind(job.queue.clone())
        .bind(job.payload.clone())
        .bind(i64::from(job.priority))
        .bind(job.run_at_ms)
        .bind(i64::from(job.max_attempts))
        .bind(job.retry_backoff_ms)
        .bind(job.timeout_ms)
        .bind(job.unique_key.clone())
        .bind(job.unique_until_ms)
        .bind(job.created_at_ms)
        .bind(job.retention_ms)
        .execute(&mut **transaction)
        .await
        .map_err(|error| sql_error("enqueue insert", error))?;
    Ok(JobId::from(job.id.clone()))
}

#[cfg(feature = "postgres")]
/// Enqueue a job inside an existing PostgreSQL transaction.
///
/// The caller owns commit/rollback. Application changes and the job can commit
/// atomically; the unique lookup and insert share the caller's transaction.
pub async fn enqueue_in_postgres_transaction<J: Job>(
    transaction: &mut Transaction<'_, sqlx::Postgres>,
    job: J,
    options: JobOptions,
) -> Result<JobId, JobError> {
    let job = prepare_new_job(job, options, DEFAULT_MAX_PAYLOAD_BYTES)?;
    insert_in_transaction::<sqlx::Postgres>(transaction, &job).await
}

#[cfg(feature = "mysql")]
/// Enqueue a job inside an existing MySQL transaction.
///
/// The caller owns commit/rollback. Application changes and the job can commit
/// atomically; the unique lookup and insert share the caller's transaction.
pub async fn enqueue_in_mysql_transaction<J: Job>(
    transaction: &mut Transaction<'_, sqlx::MySql>,
    job: J,
    options: JobOptions,
) -> Result<JobId, JobError> {
    let job = prepare_new_job(job, options, DEFAULT_MAX_PAYLOAD_BYTES)?;
    insert_in_transaction::<sqlx::MySql>(transaction, &job).await
}

fn summary_from_row<DB: SqlxDatabase>(
    row: &<DB as SqlxDatabase>::Row,
) -> Result<JobSummary, JobError>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<i64>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    let status: String = row
        .try_get(3)
        .map_err(|error| sql_error("decode status", error))?;
    Ok(JobSummary {
        id: JobId::from(
            row.try_get::<String, _>(0)
                .map_err(|error| sql_error("decode id", error))?,
        ),
        name: row
            .try_get(1)
            .map_err(|error| sql_error("decode name", error))?,
        queue: row
            .try_get(2)
            .map_err(|error| sql_error("decode queue", error))?,
        status: JobStatus::parse(&status).ok_or_else(|| JobError::new("invalid job status"))?,
        priority: i32::try_from(
            row.try_get::<i64, _>(4)
                .map_err(|error| sql_error("decode priority", error))?,
        )
        .unwrap_or(i32::MAX),
        attempts: u32::try_from(
            row.try_get::<i64, _>(5)
                .map_err(|error| sql_error("decode attempts", error))?,
        )
        .unwrap_or(u32::MAX),
        max_attempts: u32::try_from(
            row.try_get::<i64, _>(6)
                .map_err(|error| sql_error("decode max attempts", error))?,
        )
        .unwrap_or(u32::MAX),
        created_at: time_from_millis(
            row.try_get::<i64, _>(7)
                .map_err(|error| sql_error("decode created", error))?,
        ),
        run_at: time_from_millis(
            row.try_get::<i64, _>(8)
                .map_err(|error| sql_error("decode run_at", error))?,
        ),
        finished_at: row
            .try_get::<Option<i64>, _>(9)
            .map_err(|error| sql_error("decode finished", error))?
            .map(time_from_millis),
        last_error: row
            .try_get::<Option<String>, _>(10)
            .map_err(|error| sql_error("decode error", error))?,
    })
}

fn query<DB: SqlxDatabase>(sql: &str) -> String {
    convert_placeholders::<DB>(sql)
}

fn convert_placeholders<DB: SqlxDatabase>(sql: &str) -> String {
    if DB::NAME != "PostgreSQL" {
        return sql.to_owned();
    }
    let mut output = String::with_capacity(sql.len() + 16);
    let mut parameter = 1_usize;
    for character in sql.chars() {
        if character == '?' {
            output.push('$');
            output.push_str(&parameter.to_string());
            parameter += 1;
        } else {
            output.push(character);
        }
    }
    output
}

fn truncate_error(mut error: String) -> String {
    if error.len() > 2048 {
        error.truncate(2048);
    }
    error
}

fn sql_error(operation: &str, error: sqlx::Error) -> JobError {
    JobError::new(format!(
        "sql jobs backend failed during {operation}: {error}"
    ))
}

#[allow(dead_code)]
fn _assert_transaction<DB: SqlxDatabase>(_transaction: Transaction<'_, DB>) {}
