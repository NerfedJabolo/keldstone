//! Errors and result aliases for background jobs.

use std::fmt;

/// A boxed error returned by user job handlers.
pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// A job operation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobError {
    message: String,
}

impl JobError {
    /// Create a job error with a safe, bounded message.
    pub fn new(message: impl Into<String>) -> Self {
        let mut message = message.into();
        if message.len() > 2048 {
            message.truncate(2048);
        }
        Self { message }
    }

    pub(crate) fn backend(operation: &str) -> Self {
        Self::new(format!("background job backend failed during {operation}"))
    }
}

impl fmt::Display for JobError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for JobError {}

/// Result type used by job APIs.
pub type JobResult<T> = Result<T, JobError>;
