//! Job definitions, options, and execution context.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::cancellation::JobCancellationToken;
use crate::{BoxError, JobError};

/// A serializable unit of background work.
pub trait Job: Serialize + DeserializeOwned + Send + Sync + 'static {
    /// Stable name stored in the queue. Renaming it requires an application
    /// migration or a worker alias.
    const NAME: &'static str;

    /// Default execution options.
    fn options() -> JobOptions {
        JobOptions::default()
    }
}

/// Identity of a queued job.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
pub struct JobId(String);

impl JobId {
    pub(crate) fn generate() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    /// Borrow the id as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for JobId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<String> for JobId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// Lifecycle state of a job record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    /// Ready or delayed.
    Queued,
    /// Claimed by a worker.
    Running,
    /// Finished successfully.
    Completed,
    /// Exhausted retries or failed permanently.
    Failed,
    /// Cancelled before completion.
    Cancelled,
}

impl JobStatus {
    /// Lowercase wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Parse the lowercase wire value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

impl std::fmt::Display for JobStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for JobStatus {
    type Err = JobError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| JobError::new("invalid job status"))
    }
}

/// Per-enqueue overrides for job behavior.
#[derive(Debug, Clone)]
pub struct JobOptions {
    /// Logical queue name.
    pub queue: String,
    /// Higher priority jobs are claimed first.
    pub priority: i32,
    /// Delay before the job becomes eligible.
    pub delay: Option<Duration>,
    /// Maximum number of execution attempts.
    pub max_attempts: u32,
    /// Base delay for exponential retry backoff.
    pub retry_backoff: Duration,
    /// Per-attempt timeout.
    pub timeout: Option<Duration>,
    /// Optional idempotency/deduplication key.
    ///
    /// Active jobs with the same key are deduplicated. Concurrent enqueue
    /// behavior differs by backend; see the crate README's unique-key section
    /// (MySQL deduplication is best-effort across concurrent processes).
    pub unique_key: Option<String>,
    /// Optional lifetime for the unique key; active jobs are deduplicated
    /// regardless of this value.
    pub unique_for: Option<Duration>,
    /// How long terminal records are retained for admin inspection.
    pub retention: Option<Duration>,
}

impl Default for JobOptions {
    fn default() -> Self {
        Self {
            queue: "default".to_owned(),
            priority: 0,
            delay: None,
            max_attempts: 5,
            retry_backoff: Duration::from_secs(30),
            timeout: None,
            unique_key: None,
            unique_for: None,
            retention: Some(Duration::from_secs(7 * 24 * 60 * 60)),
        }
    }
}

/// Public summary returned by admin APIs.
#[derive(Debug, Clone)]
pub struct JobSummary {
    /// Job identity.
    pub id: JobId,
    /// Stable job name.
    pub name: String,
    /// Queue name.
    pub queue: String,
    /// Current state.
    pub status: JobStatus,
    /// Current priority.
    pub priority: i32,
    /// Number of attempts started.
    pub attempts: u32,
    /// Maximum attempts allowed.
    pub max_attempts: u32,
    /// Creation time.
    pub created_at: SystemTime,
    /// Next eligibility time.
    pub run_at: SystemTime,
    /// Completion/cancellation time.
    pub finished_at: Option<SystemTime>,
    /// Last bounded error message, when present.
    pub last_error: Option<String>,
}

/// Filter for admin listing.
#[derive(Debug, Clone, Default)]
pub struct JobFilter {
    /// Restrict to a queue.
    pub queue: Option<String>,
    /// Restrict to a lifecycle state.
    pub status: Option<JobStatus>,
    /// Maximum rows to return; implementations cap this value.
    pub limit: Option<usize>,
}

/// Context passed to a typed job handler.
pub struct JobContext<S> {
    pub(crate) state: Arc<S>,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) queue: String,
    pub(crate) attempt: u32,
    pub(crate) max_attempts: u32,
    pub(crate) cancellation: JobCancellationToken,
}

impl<S> Clone for JobContext<S> {
    fn clone(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
            id: self.id.clone(),
            name: self.name.clone(),
            queue: self.queue.clone(),
            attempt: self.attempt,
            max_attempts: self.max_attempts,
            cancellation: self.cancellation.clone(),
        }
    }
}

impl<S> JobContext<S> {
    /// Application state supplied to the worker.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// Job identity.
    pub fn job_id(&self) -> &str {
        &self.id
    }

    /// Stable job name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Queue name.
    pub fn queue(&self) -> &str {
        &self.queue
    }

    /// One-based attempt number.
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// Maximum attempts configured for the job.
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    /// Cooperative cancellation token, cancelled on timeout.
    pub fn cancellation_token(&self) -> &JobCancellationToken {
        &self.cancellation
    }
}

/// Convenience handler result.
pub type JobHandlerResult = Result<(), BoxError>;

/// Convenience handler future alias.
pub type JobHandlerFuture =
    std::pin::Pin<Box<dyn Future<Output = JobHandlerResult> + Send + 'static>>;
