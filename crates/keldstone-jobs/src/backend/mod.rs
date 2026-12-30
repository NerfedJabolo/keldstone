//! Internal persistence boundary shared by job clients and workers.

use std::future::Future;
use std::pin::Pin;

use crate::error::JobError;
use crate::limits::QueueControls;
use crate::wakeup::WakeupSubscription;
use crate::{JobFilter, JobId, JobStatus, JobSummary};

mod memory;
#[cfg(feature = "redis")]
pub(crate) mod redis;
#[cfg(feature = "sqlite")]
pub(crate) mod sqlite;
#[cfg(any(feature = "mysql", feature = "postgres"))]
pub(crate) mod sqlx_backend;

pub(crate) use memory::MemoryBackend;
#[cfg(feature = "redis")]
pub(crate) use redis::RedisBackend;
#[cfg(feature = "sqlite")]
pub(crate) use sqlite::SqliteBackend;
#[cfg(any(feature = "mysql", feature = "postgres"))]
pub(crate) use sqlx_backend::SqlxBackend;

pub(crate) type BackendFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, JobError>> + Send + 'a>>;

/// A fully validated job ready to persist.
#[derive(Debug, Clone)]
pub(crate) struct NewJob {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) queue: String,
    pub(crate) payload: String,
    pub(crate) priority: i32,
    pub(crate) run_at_ms: i64,
    pub(crate) max_attempts: u32,
    pub(crate) retry_backoff_ms: i64,
    pub(crate) timeout_ms: Option<i64>,
    pub(crate) unique_key: Option<String>,
    pub(crate) unique_until_ms: Option<i64>,
    pub(crate) created_at_ms: i64,
    pub(crate) retention_ms: Option<i64>,
    pub(crate) trace_parent: Option<String>,
    pub(crate) trace_state: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ClaimRequest {
    pub(crate) queues: Vec<String>,
    pub(crate) worker_id: String,
    pub(crate) lease_ms: i64,
    /// Per-queue concurrency and rate controls for this claim.
    pub(crate) limits: QueueControls,
}

#[derive(Debug, Clone)]
pub(crate) struct ClaimedJob {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) queue: String,
    pub(crate) payload: String,
    pub(crate) attempts: u32,
    pub(crate) max_attempts: u32,
    pub(crate) retry_backoff_ms: i64,
    pub(crate) timeout_ms: Option<i64>,
    #[allow(dead_code)]
    pub(crate) trace_parent: Option<String>,
    #[allow(dead_code)]
    pub(crate) trace_state: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct FailRequest {
    pub(crate) error: String,
    pub(crate) retry: bool,
    pub(crate) delay_ms: i64,
}

/// Storage operations required by the public jobs API.
#[allow(dead_code)]
pub(crate) trait JobBackend: Send + Sync + 'static {
    fn enqueue<'a>(&'a self, job: NewJob) -> BackendFuture<'a, JobId>;
    fn claim<'a>(&'a self, request: ClaimRequest) -> BackendFuture<'a, Option<ClaimedJob>>;
    fn complete<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()>;
    fn fail<'a>(&'a self, id: &'a str, failure: FailRequest) -> BackendFuture<'a, ()>;
    fn heartbeat<'a>(
        &'a self,
        id: &'a str,
        worker_id: &'a str,
        lease_ms: i64,
    ) -> BackendFuture<'a, ()>;
    fn get<'a>(&'a self, id: &'a str) -> BackendFuture<'a, Option<JobSummary>>;
    fn list<'a>(&'a self, filter: JobFilter) -> BackendFuture<'a, Vec<JobSummary>>;
    fn retry<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()>;
    fn cancel<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()>;
    fn purge<'a>(&'a self, before_ms: Option<i64>) -> BackendFuture<'a, u64>;

    /// Return a best-effort hint subscription when this backend can wake an
    /// idle worker after new work is enqueued.
    ///
    /// Hints are optional optimizations. Backends that do not implement this
    /// method, and callers that do not enable wakeups, continue to poll.
    fn wakeup(&self) -> Option<WakeupSubscription> {
        None
    }
}

#[allow(dead_code)]
pub(crate) fn terminal_status(status: JobStatus) -> bool {
    matches!(
        status,
        JobStatus::Completed | JobStatus::Failed | JobStatus::Cancelled
    )
}
