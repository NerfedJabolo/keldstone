//! Notification errors.

use std::fmt;

/// A notification delivery failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyError {
    message: String,
}

impl NotifyError {
    /// Create a bounded notification error.
    pub fn new(message: impl Into<String>) -> Self {
        let mut message = message.into();
        if message.len() > 2048 {
            message.truncate(2048);
        }
        Self { message }
    }
}

impl fmt::Display for NotifyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for NotifyError {}

/// Notification result alias.
pub type NotifyResult<T> = Result<T, NotifyError>;
