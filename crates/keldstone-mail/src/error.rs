//! Mail error types.

use std::fmt;

/// A mail operation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailError {
    message: String,
}

impl MailError {
    /// Create a bounded, safe mail error.
    pub fn new(message: impl Into<String>) -> Self {
        let mut message = message.into();
        if message.len() > 2048 {
            message.truncate(2048);
        }
        Self { message }
    }
}

impl fmt::Display for MailError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for MailError {}

/// Mail result alias.
pub type MailResult<T> = Result<T, MailError>;
