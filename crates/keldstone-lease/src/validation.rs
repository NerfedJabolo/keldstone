//! Shared bounds and validation for lease inputs.

use std::time::Duration;

use crate::{LeaseError, LeaseResult};

/// Default namespace used by the PostgreSQL backend and default Redis prefix.
pub const DEFAULT_NAMESPACE: &str = "keldstone";

/// Maximum lease name length in bytes.
pub const MAX_LEASE_NAME_BYTES: usize = 200;

/// Maximum namespace or Redis prefix length in bytes.
pub const MAX_NAMESPACE_BYTES: usize = 64;

/// Maximum owner credential length in bytes.
pub const MAX_OWNER_BYTES: usize = 64;

/// Maximum supported lease TTL.
pub const MAX_TTL: Duration = Duration::from_secs(86_400);

pub(crate) fn validate_name(name: &str) -> LeaseResult<()> {
    if valid_segment(name, MAX_LEASE_NAME_BYTES) {
        Ok(())
    } else {
        Err(LeaseError::InvalidName)
    }
}

pub(crate) fn validate_owner(owner: &str) -> LeaseResult<()> {
    if valid_segment(owner, MAX_OWNER_BYTES) {
        Ok(())
    } else {
        Err(LeaseError::InvalidOwner)
    }
}

#[cfg_attr(not(any(feature = "postgres", feature = "redis")), allow(dead_code))]
pub(crate) fn normalize_namespace(namespace: impl Into<String>) -> LeaseResult<String> {
    let namespace = namespace.into();
    let trimmed = namespace.trim_end_matches(':');
    if valid_segment(trimmed, MAX_NAMESPACE_BYTES) {
        Ok(trimmed.to_owned())
    } else {
        Err(LeaseError::InvalidNamespace)
    }
}

pub(crate) fn ttl_millis(ttl: Duration) -> LeaseResult<i64> {
    let millis = ttl.as_millis();
    if millis == 0 || millis > MAX_TTL.as_millis() {
        return Err(LeaseError::InvalidTtl);
    }
    i64::try_from(millis).map_err(|_| LeaseError::InvalidTtl)
}

fn valid_segment(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'{' && byte != b'}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces_are_bounded_and_drop_trailing_colons() {
        assert_eq!(
            normalize_namespace("example:").expect("namespace"),
            "example"
        );
        assert_eq!(
            normalize_namespace("example::").expect("namespace"),
            "example"
        );
        assert_eq!(
            normalize_namespace("bad namespace"),
            Err(LeaseError::InvalidNamespace)
        );
        assert_eq!(normalize_namespace(""), Err(LeaseError::InvalidNamespace));
        assert_eq!(
            normalize_namespace("x".repeat(MAX_NAMESPACE_BYTES + 1)),
            Err(LeaseError::InvalidNamespace)
        );
    }

    #[test]
    fn ttl_bounds_are_enforced_in_milliseconds() {
        assert_eq!(ttl_millis(Duration::from_millis(1)), Ok(1));
        assert_eq!(ttl_millis(MAX_TTL), Ok(86_400_000));
        assert_eq!(ttl_millis(Duration::ZERO), Err(LeaseError::InvalidTtl));
        assert_eq!(
            ttl_millis(Duration::from_micros(500)),
            Err(LeaseError::InvalidTtl)
        );
        assert_eq!(
            ttl_millis(MAX_TTL + Duration::from_millis(1)),
            Err(LeaseError::InvalidTtl)
        );
    }

    #[test]
    fn names_reject_whitespace_control_and_braces() {
        assert!(validate_name("orders/42:lock-v1").is_ok());
        assert_eq!(validate_name(""), Err(LeaseError::InvalidName));
        assert_eq!(validate_name("has space"), Err(LeaseError::InvalidName));
        assert_eq!(validate_name("has\nnewline"), Err(LeaseError::InvalidName));
        assert_eq!(validate_name("has{brace}"), Err(LeaseError::InvalidName));
    }
}
