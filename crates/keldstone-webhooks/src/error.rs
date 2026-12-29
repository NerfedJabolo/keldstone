//! Safe, bounded errors for webhook management and delivery.

use std::fmt;

use keldstone_jobs::JobError;

/// Maximum bytes retained in a stored or reported error message.
pub const MAX_MESSAGE_BYTES: usize = 512;

/// Result alias for webhook operations.
pub type WebhookResult<T> = Result<T, WebhookError>;

/// A webhook management, storage, or delivery failure.
///
/// Messages never include event payloads, response bodies, authorization
/// headers, or endpoint URLs. Store implementations must follow the same rule
/// when constructing [`WebhookError::Store`] values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookError {
    /// The requested endpoint, delivery, or secret does not exist.
    NotFound,
    /// A record already exists or conflicts with the current state.
    Conflict(&'static str),
    /// Caller input was invalid. The message is a safe static description.
    Invalid(&'static str),
    /// A payload exceeded the configured byte limit.
    PayloadTooLarge {
        /// Configured maximum serialized payload size.
        limit: usize,
    },
    /// A webhook store operation failed with a safe, bounded message.
    Store(String),
    /// A jobs-backed delivery operation failed with a safe, bounded message.
    Jobs(String),
    /// A delivery attempt failed. The message is safe to persist and log.
    DeliveryFailed(String),
}

impl WebhookError {
    /// Create a safe store error. The message is sanitized, bounded, and must
    /// not contain secrets or request/response bodies.
    pub fn store(message: impl Into<String>) -> Self {
        Self::Store(safe_message(message.into()))
    }

    pub(crate) fn delivery(message: impl Into<String>) -> Self {
        Self::DeliveryFailed(safe_message(message.into()))
    }
}

impl fmt::Display for WebhookError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => formatter.write_str("webhook resource not found"),
            Self::Conflict(message) => formatter.write_str(message),
            Self::Invalid(message) => formatter.write_str(message),
            Self::PayloadTooLarge { limit } => {
                write!(formatter, "webhook payload exceeds the {limit}-byte limit")
            }
            Self::Store(message) | Self::Jobs(message) | Self::DeliveryFailed(message) => {
                formatter.write_str(message)
            }
        }
    }
}

impl std::error::Error for WebhookError {}

impl From<JobError> for WebhookError {
    fn from(error: JobError) -> Self {
        Self::Jobs(safe_message(format!(
            "webhook delivery job failed: {error}"
        )))
    }
}

pub(crate) fn safe_message(mut message: String) -> String {
    if message.chars().any(char::is_control) {
        message = message
            .chars()
            .map(|character| {
                if character.is_control() {
                    ' '
                } else {
                    character
                }
            })
            .collect();
    }
    if message.len() > MAX_MESSAGE_BYTES {
        let mut end = MAX_MESSAGE_BYTES;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_sanitized_and_bounded() {
        let sanitized = safe_message("first\nsecond".to_owned());
        assert_eq!(sanitized, "first second");
        let long = safe_message("a".repeat(MAX_MESSAGE_BYTES * 2));
        assert_eq!(long.len(), MAX_MESSAGE_BYTES);
    }
}
