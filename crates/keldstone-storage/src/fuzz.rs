//! Feature-gated entry points used by the coverage-guided fuzz harness.
//!
//! These functions are not part of the supported API. They exist only when
//! the `fuzz` feature is enabled so the fuzz crate can exercise the key and
//! prefix validators without duplicating them.

/// Run the object-key validator on arbitrary bytes.
///
/// Invalid UTF-8 is rejected without reaching the key rules.
pub fn validate_key(input: &[u8]) -> bool {
    std::str::from_utf8(input).is_ok_and(|key| crate::validate_key(key).is_ok())
}

/// Run the list-prefix validator on arbitrary bytes.
///
/// Invalid UTF-8 is rejected without reaching the prefix rules.
pub fn validate_prefix(input: &[u8]) -> bool {
    std::str::from_utf8(input).is_ok_and(|prefix| crate::validate_prefix(prefix).is_ok())
}
