//! Generic SQLx-backed job storage for PostgreSQL and MySQL.

use std::collections::HashMap;
use std::sync::Arc;
#[cfg(feature = "postgres")]
use std::sync::Mutex as StdMutex;
#[cfg(feature = "postgres")]
use std::time::Duration;

use sqlx::{Database as SqlxDatabase, Pool, Row, Transaction};
use tokio::sync::Mutex;

use crate::backend::{BackendFuture, ClaimRequest, ClaimedJob, FailRequest, JobBackend, NewJob};
use crate::client::{DEFAULT_MAX_PAYLOAD_BYTES, prepare_new_job, prepare_new_job_with_clock};
use crate::error::JobError;
use crate::limits::rate_count_in_window;
#[cfg(feature = "mysql")]
use crate::schema::{MYSQL_JOBS_QUEUE_STATE_TABLE_SQL, MYSQL_JOBS_TABLE_SQL};
#[cfg(feature = "postgres")]
use crate::schema::{
    POSTGRES_JOBS_INDEX_SQL, POSTGRES_JOBS_QUEUE_STATE_TABLE_SQL, POSTGRES_JOBS_TABLE_SQL,
};
use crate::schema::{unique_key_lock_sql, unique_key_lookup_sql};
use crate::util::{now_millis_with, time_from_millis, truncate_error};
#[cfg(feature = "postgres")]
use crate::wakeup::WakeupHub;
use crate::wakeup::WakeupSubscription;
use crate::{Job, JobFilter, JobId, JobOptions, JobStatus, JobSummary};
use keldstone_clock::Clock;

/// PostgreSQL channel used for payload-free job wakeup notifications.
///
/// Each PostgreSQL enqueue, including the transactional enqueue helpers,
/// issues a transaction-scoped notify on this channel with an empty payload.
/// Workers that opt in to wakeups listen on this channel for the active
/// database. Notifications from other databases are not delivered by
/// PostgreSQL, and listeners ignore channels other than this one.
#[cfg(feature = "postgres")]
pub const POSTGRES_JOBS_WAKEUP_CHANNEL: &str = "keldstone_jobs_wakeup";

#[cfg(feature = "postgres")]
const POSTGRES_JOBS_WAKEUP_NOTIFY_SQL: &str = "SELECT pg_notify('keldstone_jobs_wakeup', '')";

#[cfg(feature = "postgres")]
const POSTGRES_JOBS_WAKEUP_INITIAL_BACKOFF: Duration = Duration::from_millis(200);
#[cfg(feature = "postgres")]
const POSTGRES_JOBS_WAKEUP_MAX_BACKOFF: Duration = Duration::from_secs(5);
#[cfg(feature = "postgres")]
const POSTGRES_JOBS_WAKEUP_STABLE_CONNECTION: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub(crate) struct SqlxBackend<DB>
where
    DB: SqlxDatabase,
{
    pool: Pool<DB>,
    transaction: Arc<Mutex<()>>,
    clock: Arc<dyn Clock>,
    #[cfg(feature = "postgres")]
    postgres_wakeup: Option<Arc<PostgresWakeup>>,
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
        Self::with_clock(pool, Arc::new(keldstone_clock::SystemClock::new()))
    }

    pub(crate) fn with_clock(pool: Pool<DB>, clock: Arc<dyn Clock>) -> Self {
        Self {
            pool,
            transaction: Arc::new(Mutex::new(())),
            clock,
            #[cfg(feature = "postgres")]
            postgres_wakeup: None,
        }
    }

    fn now(&self) -> i64 {
        now_millis_with(self.clock.as_ref())
    }
}

#[cfg(feature = "postgres")]
impl SqlxBackend<sqlx::Postgres> {
    pub(crate) fn with_postgres_wakeups(mut self) -> Self {
        let postgres_wakeup = PostgresWakeup::new(self.pool.connect_options());
        self.postgres_wakeup = Some(Arc::new(postgres_wakeup));
        self
    }
}

#[cfg(feature = "postgres")]
struct PostgresWakeup {
    hub: WakeupHub,
    connect_options: Arc<sqlx::postgres::PgConnectOptions>,
    task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
}

#[cfg(feature = "postgres")]
impl PostgresWakeup {
    fn new(connect_options: Arc<sqlx::postgres::PgConnectOptions>) -> Self {
        Self {
            hub: WakeupHub::new(),
            connect_options,
            task: StdMutex::new(None),
        }
    }

    fn subscribe(&self) -> Option<WakeupSubscription> {
        let mut task = self
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if task.as_ref().is_none_or(|task| task.is_finished()) {
            let handle = tokio::runtime::Handle::try_current().ok()?;
            let hub = self.hub.clone();
            let connect_options = Arc::clone(&self.connect_options);
            *task = Some(handle.spawn(listen_for_job_wakeups(hub, connect_options)));
        }
        Some(self.hub.subscribe())
    }
}

#[cfg(feature = "postgres")]
impl Drop for PostgresWakeup {
    fn drop(&mut self) {
        let mut task = self
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(task) = task.take() {
            task.abort();
        }
    }
}

#[cfg(feature = "postgres")]
async fn listen_for_job_wakeups(
    hub: WakeupHub,
    connect_options: Arc<sqlx::postgres::PgConnectOptions>,
) {
    use sqlx::postgres::PgListener;

    // The listener owns a dedicated connection derived from the application
    // pool's options so it cannot starve claim queries that share the pool.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .max_lifetime(None)
        .idle_timeout(None)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy_with((*connect_options).clone());
    let mut backoff = POSTGRES_JOBS_WAKEUP_INITIAL_BACKOFF;

    loop {
        let connected_at = tokio::time::Instant::now();
        let mut healthy = false;
        match PgListener::connect_with(&pool).await {
            Ok(mut listener) => {
                // Reconnection and its backoff are owned by this supervisor,
                // not by sqlx's internal eager-reconnect loop.
                listener.eager_reconnect(false);
                match listener.listen(POSTGRES_JOBS_WAKEUP_CHANNEL).await {
                    Ok(()) => {
                        // A connection can be established after work was
                        // enqueued during the outage. Treat LISTEN readiness
                        // as a catch-up hint; real claims still decide work.
                        hub.notify();
                        loop {
                            match listener.try_recv().await {
                                Ok(Some(notification)) => {
                                    healthy = true;
                                    if notification.channel() == POSTGRES_JOBS_WAKEUP_CHANNEL {
                                        hub.notify();
                                    }
                                }
                                Ok(None) => {
                                    tracing::warn!(
                                        "background jobs PostgreSQL wakeup listener lost its \
                                         connection; reconnecting"
                                    );
                                    break;
                                }
                                Err(_) => {
                                    tracing::warn!(
                                        "background jobs PostgreSQL wakeup listener failed; \
                                         reconnecting"
                                    );
                                    break;
                                }
                            }
                        }
                    }
                    Err(_) => {
                        tracing::warn!(
                            "background jobs PostgreSQL wakeup listener could not subscribe; \
                             reconnecting"
                        );
                    }
                }
            }
            Err(_) => {
                tracing::warn!(
                    "background jobs PostgreSQL wakeup listener could not connect; reconnecting"
                );
            }
        }

        if healthy || connected_at.elapsed() >= POSTGRES_JOBS_WAKEUP_STABLE_CONNECTION {
            backoff = POSTGRES_JOBS_WAKEUP_INITIAL_BACKOFF;
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(POSTGRES_JOBS_WAKEUP_MAX_BACKOFF);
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
    sqlx::query(POSTGRES_JOBS_QUEUE_STATE_TABLE_SQL)
        .execute(pool)
        .await
        .map_err(|error| sql_error("postgres setup queue state", error))?;
    for statement in [
        "ALTER TABLE keldstone_jobs ADD COLUMN trace_parent TEXT",
        "ALTER TABLE keldstone_jobs ADD COLUMN trace_state TEXT",
    ] {
        let _ = sqlx::query(statement).execute(pool).await;
    }
    Ok(())
}

#[cfg(feature = "mysql")]
/// Create the MySQL jobs schema.
pub async fn setup_mysql(pool: &sqlx::MySqlPool) -> Result<(), JobError> {
    sqlx::query(MYSQL_JOBS_TABLE_SQL)
        .execute(pool)
        .await
        .map_err(|error| sql_error("mysql setup", error))?;
    sqlx::query(MYSQL_JOBS_QUEUE_STATE_TABLE_SQL)
        .execute(pool)
        .await
        .map_err(|error| sql_error("mysql setup queue state", error))?;
    for statement in [
        "ALTER TABLE keldstone_jobs ADD COLUMN trace_parent TEXT",
        "ALTER TABLE keldstone_jobs ADD COLUMN trace_state TEXT",
    ] {
        let _ = sqlx::query(statement).execute(pool).await;
    }
    Ok(())
}

impl<DB> JobBackend for SqlxBackend<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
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
            let id = insert_in_transaction::<DB>(&mut transaction, &job, self.now()).await?;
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
                .begin()
                .await
                .map_err(|error| sql_error("claim", error))?;
            let terminal = query::<DB>(
                "UPDATE keldstone_jobs SET status = 'failed', finished_at = ?, last_error = 'worker lease expired', \
                 worker_id = NULL, lease_until = NULL, \
                 retain_until = CASE WHEN retention_ms IS NULL THEN NULL ELSE ? + retention_ms END \
                 WHERE status = 'running' AND lease_until IS NOT NULL AND lease_until <= ? \
                 AND attempts >= max_attempts",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(terminal.as_str()))
                .bind(now)
                .bind(now)
                .bind(now)
                .execute(&mut *transaction)
                .await
                .map_err(|error| sql_error("claim expired terminal", error))?;
            let retry = query::<DB>(
                "UPDATE keldstone_jobs SET status = 'queued', run_at = ?, last_error = 'worker lease expired', \
                 worker_id = NULL, lease_until = NULL \
                 WHERE status = 'running' AND lease_until IS NOT NULL AND lease_until <= ? \
                 AND attempts < max_attempts",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(retry.as_str()))
                .bind(now)
                .bind(now)
                .execute(&mut *transaction)
                .await
                .map_err(|error| sql_error("claim expired retry", error))?;

            let mut limited_queues: Vec<&str> = request
                .queues
                .iter()
                .filter(|queue| request.limits.for_queue(queue).is_some())
                .map(String::as_str)
                .collect();
            limited_queues.sort_unstable();
            limited_queues.dedup();
            let mut rate_states: HashMap<String, (i64, i64, i64)> = HashMap::new();
            for queue in &limited_queues {
                let insert_sql = if DB::NAME == "PostgreSQL" {
                    query::<DB>(
                        "INSERT INTO keldstone_jobs_queue_state (queue) VALUES (?) \
                         ON CONFLICT (queue) DO NOTHING",
                    )
                } else {
                    query::<DB>("INSERT IGNORE INTO keldstone_jobs_queue_state (queue) VALUES (?)")
                };
                sqlx::query::<DB>(sqlx::AssertSqlSafe(insert_sql.as_str()))
                    .bind((*queue).to_owned())
                    .execute(&mut *transaction)
                    .await
                    .map_err(|error| sql_error("claim queue state insert", error))?;
                let lock_sql = query::<DB>(
                    "SELECT rate_window_start, rate_window_ms, rate_count \
                     FROM keldstone_jobs_queue_state WHERE queue = ? FOR UPDATE",
                );
                let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(lock_sql.as_str()))
                    .bind((*queue).to_owned())
                    .fetch_one(&mut *transaction)
                    .await
                    .map_err(|error| sql_error("claim queue state lock", error))?;
                rate_states.insert(
                    (*queue).to_owned(),
                    (
                        row.try_get(0)
                            .map_err(|error| sql_error("claim queue state start", error))?,
                        row.try_get(1)
                            .map_err(|error| sql_error("claim queue state window", error))?,
                        row.try_get(2)
                            .map_err(|error| sql_error("claim queue state count", error))?,
                    ),
                );
            }

            let mut allowed_queues = Vec::with_capacity(request.queues.len());
            for queue in &request.queues {
                let mut allowed = true;
                if let Some(limit) = request.limits.for_queue(queue) {
                    if let Some(concurrency) = limit.concurrency {
                        let count_sql = query::<DB>(
                            "SELECT id FROM keldstone_jobs \
                             WHERE status = 'running' AND queue = ? \
                             ORDER BY id LIMIT ? FOR UPDATE",
                        );
                        let running = sqlx::query::<DB>(sqlx::AssertSqlSafe(count_sql.as_str()))
                            .bind(queue.clone())
                            .bind(i64::from(concurrency) + 1)
                            .fetch_all(&mut *transaction)
                            .await
                            .map_err(|error| sql_error("claim queue concurrency", error))?;
                        if u64::try_from(running.len()).unwrap_or(u64::MAX)
                            >= u64::from(concurrency)
                        {
                            allowed = false;
                        }
                    }
                    if allowed && let Some(rate) = limit.rate {
                        let (window_start, window_ms, count) =
                            rate_states.get(queue).copied().unwrap_or((0, 0, 0));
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

            let mut select = String::from(
                "SELECT id FROM keldstone_jobs WHERE status = 'queued' AND run_at <= ? AND queue IN (",
            );
            for index in 0..allowed_queues.len() {
                if index > 0 {
                    select.push_str(", ");
                }
                select.push('?');
            }
            select.push_str(") ORDER BY priority DESC, run_at ASC, id ASC LIMIT 1");
            let select = convert_placeholders::<DB>(&select);
            let mut select_query =
                sqlx::query_scalar::<DB, String>(sqlx::AssertSqlSafe(select.as_str())).bind(now);
            for queue in &allowed_queues {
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
                "UPDATE keldstone_jobs SET status = 'running', attempts = attempts + 1, \
                 worker_id = ?, lease_until = ? WHERE id = ? AND status = 'queued'",
            );
            let changed = sqlx::query::<DB>(sqlx::AssertSqlSafe(mark.as_str()))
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
                "SELECT id, name, queue, payload, trace_parent, trace_state, attempts, max_attempts, retry_backoff_ms, timeout_ms \
                 FROM keldstone_jobs WHERE id = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(fetch.as_str()))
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
                trace_parent: row
                    .try_get(4)
                    .map_err(|error| sql_error("claim trace_parent", error))?,
                trace_state: row
                    .try_get(5)
                    .map_err(|error| sql_error("claim trace_state", error))?,
                attempts: u32::try_from(
                    row.try_get::<i64, _>(6)
                        .map_err(|error| sql_error("claim attempts", error))?,
                )
                .unwrap_or(u32::MAX),
                max_attempts: u32::try_from(
                    row.try_get::<i64, _>(7)
                        .map_err(|error| sql_error("claim max attempts", error))?,
                )
                .unwrap_or(u32::MAX),
                retry_backoff_ms: row
                    .try_get(8)
                    .map_err(|error| sql_error("claim backoff", error))?,
                timeout_ms: row
                    .try_get(9)
                    .map_err(|error| sql_error("claim timeout", error))?,
            };
            if let Some(rate) = request
                .limits
                .for_queue(&claimed.queue)
                .and_then(|limit| limit.rate)
            {
                let (window_start, window_ms, count) = rate_states
                    .get(&claimed.queue)
                    .copied()
                    .unwrap_or((0, 0, 0));
                let count = rate_count_in_window(window_start, window_ms, count, rate, now);
                let update_sql = query::<DB>(
                    "UPDATE keldstone_jobs_queue_state SET rate_window_start = ?, \
                     rate_window_ms = ?, rate_count = ? WHERE queue = ?",
                );
                sqlx::query::<DB>(sqlx::AssertSqlSafe(update_sql.as_str()))
                    .bind(rate.window_start(now))
                    .bind(rate.interval_ms)
                    .bind(count + 1)
                    .bind(claimed.queue.clone())
                    .execute(&mut *transaction)
                    .await
                    .map_err(|error| sql_error("claim queue state update", error))?;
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
            let sql = query::<DB>(
                "UPDATE keldstone_jobs SET status = 'completed', finished_at = ?, worker_id = NULL, \
                 lease_until = NULL, last_error = NULL, \
                 retain_until = CASE WHEN retention_ms IS NULL THEN NULL ELSE ? + retention_ms END \
                 WHERE id = ? AND status = 'running'",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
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
            let now = self.now();
            let retry = i64::from(failure.retry);
            let next_run = now + failure.delay_ms.max(0);
            let sql = query::<DB>(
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
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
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
                "UPDATE keldstone_jobs SET lease_until = ? \
                 WHERE id = ? AND worker_id = ? AND status = 'running'",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(self.now() + lease_ms.max(1))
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
                 created_at, run_at, finished_at, last_error FROM keldstone_jobs WHERE id = ?",
            );
            let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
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
                 created_at, run_at, finished_at, last_error FROM keldstone_jobs WHERE 1 = 1",
            );
            if filter.queue.is_some() {
                sql.push_str(" AND queue = ?");
            }
            if filter.status.is_some() {
                sql.push_str(" AND status = ?");
            }
            sql.push_str(" ORDER BY created_at ASC, id ASC LIMIT ?");
            let sql = convert_placeholders::<DB>(&sql);
            let mut list_query = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()));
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
            let now = self.now();
            let sql = query::<DB>(
                "UPDATE keldstone_jobs SET status = 'queued', attempts = 0, run_at = ?, \
                 worker_id = NULL, lease_until = NULL, last_error = NULL, \
                 finished_at = NULL, retain_until = NULL \
                 WHERE id = ? AND status IN ('completed', 'failed', 'cancelled')",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(now)
                .bind(id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(|error| sql_error("retry", error))?;
            if result.affected() == 0 {
                let sql = query::<DB>("SELECT status FROM keldstone_jobs WHERE id = ?");
                let exists = sqlx::query_scalar::<DB, String>(sqlx::AssertSqlSafe(sql.as_str()))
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
            let now = self.now();
            let sql = query::<DB>(
                "UPDATE keldstone_jobs SET status = 'cancelled', finished_at = ?, \
                 worker_id = NULL, lease_until = NULL, \
                 retain_until = CASE WHEN retention_ms IS NULL THEN NULL ELSE ? + retention_ms END \
                 WHERE id = ? AND status IN ('queued', 'running')",
            );
            let result = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(now)
                .bind(now)
                .bind(id.to_owned())
                .execute(&self.pool)
                .await
                .map_err(|error| sql_error("cancel", error))?;
            if result.affected() == 0 {
                let sql = query::<DB>("SELECT status FROM keldstone_jobs WHERE id = ?");
                let exists = sqlx::query_scalar::<DB, String>(sqlx::AssertSqlSafe(sql.as_str()))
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
                    "DELETE FROM keldstone_jobs WHERE status IN ('completed', 'failed', 'cancelled') \
                     AND finished_at IS NOT NULL AND finished_at < ?",
                )
            } else {
                query::<DB>(
                    "DELETE FROM keldstone_jobs WHERE status IN ('completed', 'failed', 'cancelled')",
                )
            };
            let result = match before_ms {
                Some(before) => sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(before)
                    .execute(&self.pool)
                    .await
                    .map_err(|error| sql_error("purge", error))?,
                None => sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                    .execute(&self.pool)
                    .await
                    .map_err(|error| sql_error("purge", error))?,
            };
            Ok(result.affected())
        })
    }

    fn wakeup(&self) -> Option<WakeupSubscription> {
        #[cfg(feature = "postgres")]
        {
            self.postgres_wakeup
                .as_ref()
                .and_then(|wakeup| wakeup.subscribe())
        }
        #[cfg(not(feature = "postgres"))]
        {
            None
        }
    }
}

async fn insert_in_transaction<DB>(
    transaction: &mut Transaction<'_, DB>,
    job: &NewJob,
    now: i64,
) -> Result<JobId, JobError>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<i64>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<String>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    if let Some(unique_key) = job.unique_key.clone() {
        if let Some(lock_sql) = unique_key_lock_sql(DB::NAME) {
            // Serialize concurrent enqueues that share a unique key across
            // connections and processes. A 64-bit hash collision only makes
            // unrelated keys wait on each other; it cannot merge two jobs.
            // The lock is held until this transaction commits or rolls back.
            let lock_sql = query::<DB>(lock_sql);
            sqlx::query::<DB>(sqlx::AssertSqlSafe(lock_sql.as_str()))
                .bind(unique_key.clone())
                .execute(&mut **transaction)
                .await
                .map_err(|error| sql_error("enqueue unique lock", error))?;
        }
        // MySQL has no transaction-scoped lock here that is safe for
        // caller-owned transactions, so its lookup and insert remain
        // best-effort across concurrent connections (see the crate README).
        let sql = query::<DB>(unique_key_lookup_sql(DB::NAME));
        let existing = sqlx::query_scalar::<DB, String>(sqlx::AssertSqlSafe(sql.as_str()))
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
        "INSERT INTO keldstone_jobs \
         (id, name, queue, payload, trace_parent, trace_state, priority, status, run_at, attempts, max_attempts, \
          retry_backoff_ms, timeout_ms, unique_key, unique_until, worker_id, lease_until, \
          last_error, created_at, finished_at, retention_ms, retain_until) \
         VALUES (?, ?, ?, ?, ?, ?, ?, 'queued', ?, 0, ?, ?, ?, ?, ?, NULL, NULL, NULL, ?, NULL, ?, NULL)",
    );
    sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(job.id.clone())
        .bind(job.name.clone())
        .bind(job.queue.clone())
        .bind(job.payload.clone())
        .bind(job.trace_parent.clone())
        .bind(job.trace_state.clone())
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
    #[cfg(feature = "postgres")]
    if DB::NAME == "PostgreSQL" {
        // NOTIFY is transactional: it is delivered only if the caller commits
        // the enqueue, and it carries only a fixed channel name with an empty
        // payload. Workers treat it as a hint and still claim from the table.
        sqlx::query::<DB>(sqlx::AssertSqlSafe(POSTGRES_JOBS_WAKEUP_NOTIFY_SQL))
            .execute(&mut **transaction)
            .await
            .map_err(|error| sql_error("enqueue notify", error))?;
    }
    Ok(JobId::from(job.id.clone()))
}

#[cfg(feature = "postgres")]
/// Enqueue a job inside an existing PostgreSQL transaction.
///
/// The caller owns commit/rollback. Application changes and the job can commit
/// atomically; the unique lookup and insert share the caller's transaction.
///
/// This helper uses the system clock for job timestamps and unique-window
/// checks. Use [`enqueue_in_postgres_transaction_with_clock`] to supply the
/// clock shared by the `JobClient` and worker.
pub async fn enqueue_in_postgres_transaction<J: Job>(
    transaction: &mut Transaction<'_, sqlx::Postgres>,
    job: J,
    options: JobOptions,
) -> Result<JobId, JobError> {
    let job = prepare_new_job(job, options, DEFAULT_MAX_PAYLOAD_BYTES)?;
    let now = job.created_at_ms;
    insert_in_transaction::<sqlx::Postgres>(transaction, &job, now).await
}

#[cfg(feature = "postgres")]
/// Enqueue a job inside an existing PostgreSQL transaction using an explicit
/// clock.
///
/// This is the clock-aware counterpart of
/// [`enqueue_in_postgres_transaction`]. The caller owns commit/rollback. The
/// supplied `clock` determines `created_at`, `run_at`, and unique-window
/// checks, so pass the same clock as the `JobClient`/worker (for example
/// [`JobClient::clock`](crate::JobClient::clock)). The original helper keeps
/// its system-clock default.
pub async fn enqueue_in_postgres_transaction_with_clock<J: Job>(
    transaction: &mut Transaction<'_, sqlx::Postgres>,
    job: J,
    options: JobOptions,
    clock: Arc<dyn Clock>,
) -> Result<JobId, JobError> {
    let job = prepare_new_job_with_clock(job, options, DEFAULT_MAX_PAYLOAD_BYTES, clock.as_ref())?;
    let now = job.created_at_ms;
    insert_in_transaction::<sqlx::Postgres>(transaction, &job, now).await
}

#[cfg(feature = "mysql")]
/// Enqueue a job inside an existing MySQL transaction.
///
/// The caller owns commit/rollback. Application changes and the job can commit
/// atomically; the unique lookup and insert share the caller's transaction.
///
/// This helper uses the system clock for job timestamps and unique-window
/// checks. Use [`enqueue_in_mysql_transaction_with_clock`] to supply the clock
/// shared by the `JobClient` and worker.
pub async fn enqueue_in_mysql_transaction<J: Job>(
    transaction: &mut Transaction<'_, sqlx::MySql>,
    job: J,
    options: JobOptions,
) -> Result<JobId, JobError> {
    let job = prepare_new_job(job, options, DEFAULT_MAX_PAYLOAD_BYTES)?;
    let now = job.created_at_ms;
    insert_in_transaction::<sqlx::MySql>(transaction, &job, now).await
}

#[cfg(feature = "mysql")]
/// Enqueue a job inside an existing MySQL transaction using an explicit clock.
///
/// This is the clock-aware counterpart of [`enqueue_in_mysql_transaction`].
/// The caller owns commit/rollback. The supplied `clock` determines
/// `created_at`, `run_at`, and unique-window checks, so pass the same clock as
/// the `JobClient`/worker (for example
/// [`JobClient::clock`](crate::JobClient::clock)). The original helper keeps
/// its system-clock default.
pub async fn enqueue_in_mysql_transaction_with_clock<J: Job>(
    transaction: &mut Transaction<'_, sqlx::MySql>,
    job: J,
    options: JobOptions,
    clock: Arc<dyn Clock>,
) -> Result<JobId, JobError> {
    let job = prepare_new_job_with_clock(job, options, DEFAULT_MAX_PAYLOAD_BYTES, clock.as_ref())?;
    let now = job.created_at_ms;
    insert_in_transaction::<sqlx::MySql>(transaction, &job, now).await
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

fn sql_error(operation: &str, error: sqlx::Error) -> JobError {
    JobError::new(format!(
        "sql jobs backend failed during {operation}: {error}"
    ))
}

#[allow(dead_code)]
fn _assert_transaction<DB: SqlxDatabase>(_transaction: Transaction<'_, DB>) {}
