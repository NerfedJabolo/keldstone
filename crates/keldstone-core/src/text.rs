//! Shared text helpers for bounded, UTF-8-safe output.

/// Truncate an owned string to at most `max_bytes` bytes without splitting a
/// UTF-8 character.
///
/// No ellipsis is appended. Strings already within the limit are unchanged.
pub fn truncate_utf8(value: &mut String, max_bytes: usize) {
    if value.len() <= max_bytes {
        return;
    }
    #[allow(clippy::disallowed_methods)]
    value.truncate(value.floor_char_boundary(max_bytes));
}

/// Borrow at most `max_bytes` bytes of a string without splitting a UTF-8
/// character.
pub fn truncate_utf8_str(value: &str, max_bytes: usize) -> &str {
    &value[..value.floor_char_boundary(max_bytes)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_preserves_character_boundaries() {
        let mut value = "aé中z".to_owned();
        truncate_utf8(&mut value, 4);
        assert_eq!(value, "aé");

        let mut short = "aé中z".to_owned();
        truncate_utf8(&mut short, 100);
        assert_eq!(short, "aé中z");

        assert_eq!(truncate_utf8_str("aé中z", 4), "aé");
        assert_eq!(truncate_utf8_str("aé中z", 0), "");
    }
}
