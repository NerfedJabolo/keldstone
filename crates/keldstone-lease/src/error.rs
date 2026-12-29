//! Safe lease errors.

use std::fmt;

/// A lease operation failure.
///
/// Errors never contain lease names, owner credentials, backend URLs, or raw
/// driver messages. The [`LeaseError::Backend`] payload is a static operation
/// label so failures remain safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseError {
    /// The lease name is empty, too long, or contains unsupported bytes.
    InvalidName,
    /// The namespace/prefix is empty, too long, or contains unsupported bytes.
    InvalidNamespace,
    /// The opaque owner credential is empty, too long, or invalid.
    InvalidOwner,
    /// The requested TTL is outside the supported range.
    InvalidTtl,
    /// The bounded in-memory backend cannot hold another active lease.
    Capacity,
    /// A storage backend operation failed.
    Backend(&'static str),
}

impl fmt::Display for LeaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName => formatter.write_str("lease name is invalid"),
            Self::InvalidNamespace => formatter.write_str("lease namespace is invalid"),
            Self::InvalidOwner => formatter.write_str("lease owner credential is invalid"),
            Self::InvalidTtl => formatter.write_str("lease TTL is outside the supported range"),
            Self::Capacity => formatter.write_str("in-memory lease capacity is exhausted"),
            Self::Backend(operation) => {
                write!(formatter, "lease backend failed during {operation}")
            }
        }
    }
}

impl std::error::Error for LeaseError {}

/// Result alias for lease operations.
pub type LeaseResult<T> = Result<T, LeaseError>;
