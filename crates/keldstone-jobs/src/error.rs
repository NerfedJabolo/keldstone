//! Errors and result aliases for background jobs.

use std::fmt;

use crate::util::truncate_error;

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
        Self {
            message: truncate_error(message.into()),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_truncated_on_character_boundaries() {
        let message = format!("a{}", "é".repeat(1024));
        assert_eq!(message.len(), 2049);
        let error = JobError::new(message);
        assert_eq!(error.to_string().len(), 2047);
        assert!(error.to_string().is_char_boundary(error.to_string().len()));
        assert!(error.to_string().starts_with('a'));
    }

    #[test]
    fn short_messages_are_preserved() {
        assert_eq!(JobError::new("boom").to_string(), "boom");
    }
}
