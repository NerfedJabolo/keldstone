//! Public job client and admin facade.

use std::sync::Arc;
use std::time::SystemTime;

use crate::backend::{JobBackend, NewJob};
use crate::job::{Job, JobFilter, JobId, JobOptions, JobSummary};
use crate::util::{duration_millis, until_millis};
use crate::{JobError, JobResult};

pub(crate) const DEFAULT_MAX_PAYLOAD_BYTES: usize = 64 * 1024;

/// Cloneable handle used to enqueue and inspect jobs.
#[derive(Clone)]
pub struct JobClient {
    pub(crate) backend: Arc<dyn JobBackend>,
    max_payload_bytes: usize,
}

impl std::fmt::Debug for JobClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JobClient")
            .field("max_payload_bytes", &self.max_payload_bytes)
            .finish_non_exhaustive()
    }
}

impl JobClient {
    pub(crate) fn new(backend: Arc<dyn JobBackend>) -> Self {
        Self {
            backend,
            max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
        }
    }

    /// Create a single-process in-memory client.
    pub fn memory() -> Self {
        Self::new(Arc::new(crate::backend::MemoryBackend::new()))
    }

    /// Create a SQLite client. The caller must apply [`setup_sqlite`] first.
    ///
    /// [`setup_sqlite`]: crate::setup_sqlite
    #[cfg(feature = "sqlite")]
    pub fn sqlite(pool: sqlx::SqlitePool) -> Self {
        Self::new(Arc::new(crate::backend::SqliteBackend::new(pool)))
    }

    /// Create a PostgreSQL client using the existing SQLx 0.8 family.
    #[cfg(feature = "postgres")]
    pub fn postgres(pool: sqlx::PgPool) -> Self {
        Self::new(Arc::new(
            crate::backend::SqlxBackend::<sqlx::Postgres>::new(pool),
        ))
    }

    /// Create a MySQL client using the existing SQLx 0.8 family.
    #[cfg(feature = "mysql")]
    pub fn mysql(pool: sqlx::MySqlPool) -> Self {
        Self::new(Arc::new(crate::backend::SqlxBackend::<sqlx::MySql>::new(
            pool,
        )))
    }

    /// Connect a Redis client from a Redis URL.
    ///
    /// Redis enqueue is independent from SQL transactions; use the SQL
    /// transactional helpers when application data must commit atomically.
    #[cfg(feature = "redis")]
    pub async fn redis(url: &str) -> JobResult<Self> {
        Self::redis_with_prefix(url, "rustify_jobs").await
    }

    /// Connect a Redis client with a custom key prefix.
    #[cfg(feature = "redis")]
    pub async fn redis_with_prefix(url: &str, prefix: impl Into<String>) -> JobResult<Self> {
        let client =
            redis::Client::open(url).map_err(|_| JobError::new("invalid Redis jobs URL"))?;
        let connection = redis::aio::ConnectionManager::new(client)
            .await
            .map_err(|_| JobError::new("could not connect Redis jobs backend"))?;
        Ok(Self::new(Arc::new(crate::backend::RedisBackend::new(
            connection,
            prefix.into(),
        )?)))
    }

    /// Override the maximum serialized job payload size.
    pub fn with_max_payload_bytes(mut self, bytes: usize) -> Self {
        self.max_payload_bytes = bytes.max(1);
        self
    }

    /// Enqueue a job using its default options.
    pub async fn enqueue<J: Job>(&self, job: J) -> JobResult<JobId> {
        self.enqueue_with_options(job, J::options()).await
    }

    /// Enqueue a job with explicit options.
    pub async fn enqueue_with_options<J: Job>(
        &self,
        job: J,
        options: JobOptions,
    ) -> JobResult<JobId> {
        let job = prepare_new_job(job, options, self.max_payload_bytes)?;
        self.backend.enqueue(job).await
    }

    /// Fetch one job summary.
    pub async fn get(&self, id: &JobId) -> JobResult<Option<JobSummary>> {
        self.backend.get(id.as_str()).await
    }

    /// List job summaries.
    pub async fn list(&self, filter: JobFilter) -> JobResult<Vec<JobSummary>> {
        self.backend.list(filter).await
    }

    /// Requeue a terminal job with a fresh attempt budget.
    pub async fn retry(&self, id: &JobId) -> JobResult<()> {
        self.backend.retry(id.as_str()).await
    }

    /// Cancel a queued or running job. Terminal jobs are left unchanged.
    pub async fn cancel(&self, id: &JobId) -> JobResult<()> {
        self.backend.cancel(id.as_str()).await
    }

    /// Delete terminal jobs finished before `before`; `None` deletes all
    /// terminal jobs. Returns the number of removed records.
    pub async fn purge(&self, before: Option<SystemTime>) -> JobResult<u64> {
        self.backend.purge(before.map(until_millis)).await
    }

    pub(crate) fn backend_arc(&self) -> Arc<dyn JobBackend> {
        Arc::clone(&self.backend)
    }
}

pub(crate) fn prepare_new_job<J: Job>(
    job: J,
    options: JobOptions,
    max_payload_bytes: usize,
) -> JobResult<NewJob> {
    if J::NAME.trim().is_empty() {
        return Err(JobError::new("job name must not be empty"));
    }
    if options.queue.trim().is_empty() {
        return Err(JobError::new("job queue must not be empty"));
    }
    if options.max_attempts == 0 {
        return Err(JobError::new("max_attempts must be at least 1"));
    }
    let payload = serde_json::to_string(&job)
        .map_err(|_| JobError::new("job payload could not be serialized"))?;
    if payload.len() > max_payload_bytes {
        return Err(JobError::new(
            "job payload exceeds the configured size limit",
        ));
    }
    let now = crate::util::now_millis();
    let run_at_ms = now.saturating_add(options.delay.map(duration_millis).unwrap_or(0));
    let unique_key = options.unique_key.filter(|key| !key.trim().is_empty());
    let unique_until_ms = unique_key.as_ref().and_then(|_| {
        options
            .unique_for
            .map(|duration| now.saturating_add(duration_millis(duration)))
    });
    let retention_ms = options.retention.map(duration_millis);
    Ok(NewJob {
        id: JobId::generate().to_string(),
        name: J::NAME.to_owned(),
        queue: options.queue,
        payload,
        priority: options.priority,
        run_at_ms,
        max_attempts: options.max_attempts,
        retry_backoff_ms: duration_millis(options.retry_backoff),
        timeout_ms: options.timeout.map(duration_millis),
        unique_key,
        unique_until_ms,
        created_at_ms: now,
        retention_ms,
    })
}
