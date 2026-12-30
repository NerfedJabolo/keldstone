//! Cache errors and result aliases.

use std::fmt;

const MAX_MESSAGE_BYTES: usize = 1024;

/// A cache operation failure with a safe, bounded message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheError {
    message: String,
}

impl CacheError {
    /// Create a cache error with a bounded message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: bound_message(message.into()),
        }
    }

    /// Wrap a loader failure. The loader owns the message content.
    pub fn loader(message: impl Into<String>) -> Self {
        Self::new(message)
    }

    /// A backend operation failed. Provider details are deliberately omitted.
    pub fn backend(operation: &str) -> Self {
        Self::new(format!("cache backend failed during {operation}"))
    }

    /// The configured number of concurrent loaders is already running.
    pub fn overloaded() -> Self {
        Self::new("too many in-flight cache loaders")
    }

    /// A coalesced loader stopped without producing a value.
    pub fn cancelled() -> Self {
        Self::new("cache load was cancelled")
    }

    /// A distributed fill caller waited longer than its configured bound.
    pub fn timed_out() -> Self {
        Self::new("distributed cache fill timed out")
    }

    /// A distributed fill lease was lost before its result could be published.
    pub fn lease_lost() -> Self {
        Self::new("distributed cache fill lease was lost")
    }
}

impl fmt::Display for CacheError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for CacheError {}

/// Result type used by cache APIs.
pub type CacheResult<T> = Result<T, CacheError>;

fn bound_message(mut message: String) -> String {
    if message.len() <= MAX_MESSAGE_BYTES {
        return message;
    }
    let mut end = MAX_MESSAGE_BYTES;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message.truncate(end);
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_bounded_on_character_boundaries() {
        let long = "é".repeat(MAX_MESSAGE_BYTES);
        let error = CacheError::new(long);
        assert!(error.message.len() <= MAX_MESSAGE_BYTES);
        assert!(error.message.is_char_boundary(error.message.len()));
        assert!(error.message.starts_with('é'));
    }

    #[test]
    fn short_messages_are_preserved() {
        assert_eq!(CacheError::loader("boom").to_string(), "boom");
        assert_eq!(
            CacheError::overloaded().to_string(),
            "too many in-flight cache loaders"
        );
        assert_eq!(
            CacheError::timed_out().to_string(),
            "distributed cache fill timed out"
        );
        assert_eq!(
            CacheError::lease_lost().to_string(),
            "distributed cache fill lease was lost"
        );
    }
}
