//! Pub/sub errors.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PubSubError {
    message: String,
}

impl PubSubError {
    /// Create a pub/sub error.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for PubSubError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for PubSubError {}

pub type PubSubResult<T> = Result<T, PubSubError>;
