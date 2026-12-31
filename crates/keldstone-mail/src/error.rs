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
            message.truncate(message.floor_char_boundary(2048));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_multibyte_messages_truncate_on_character_boundaries() {
        // 1 + 1024 * 2 = 2049 bytes; byte 2048 falls inside the final "é".
        let error = MailError::new(format!("a{}", "é".repeat(1024)));
        assert_eq!(error.to_string().len(), 2047);
        assert!(error.to_string().starts_with('a'));
    }

    #[test]
    fn short_messages_are_preserved() {
        assert_eq!(MailError::new("boom").to_string(), "boom");
    }
}
