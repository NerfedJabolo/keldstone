//! Time helpers shared by backends.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone_clock::Clock;

/// Maximum bytes retained for any stored or returned job error message.
pub(crate) const MAX_ERROR_BYTES: usize = 2048;

pub(crate) fn now_millis_with(clock: &dyn Clock) -> i64 {
    clock
        .now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub(crate) fn duration_millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

pub(crate) fn time_from_millis(millis: i64) -> SystemTime {
    if millis <= 0 {
        return UNIX_EPOCH;
    }
    UNIX_EPOCH + Duration::from_millis(u64::try_from(millis).unwrap_or(u64::MAX))
}

pub(crate) fn until_millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub(crate) fn retry_delay_millis(base_ms: i64, attempt: u32) -> i64 {
    if base_ms <= 0 {
        return 0;
    }
    let exponent = attempt.saturating_sub(1).min(20);
    let multiplier = 1_i64
        .checked_shl(exponent)
        .unwrap_or(i64::MAX / base_ms.max(1));
    base_ms
        .checked_mul(multiplier)
        .unwrap_or(i64::MAX)
        .min(24 * 60 * 60 * 1000)
}

/// Bound an error message without splitting a UTF-8 character.
pub(crate) fn truncate_error(error: String) -> String {
    truncate_string(error, MAX_ERROR_BYTES)
}

fn truncate_string(mut value: String, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value;
    }
    value.truncate(value.floor_char_boundary(max_bytes));
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_lands_on_character_boundaries_for_each_limit() {
        for limit in [1024, MAX_ERROR_BYTES] {
            let value = format!("a{}", "é".repeat(limit / 2));
            assert_eq!(value.len(), limit + 1);
            let truncated = truncate_string(value, limit);
            assert_eq!(truncated.len(), limit - 1);
            assert!(truncated.is_char_boundary(truncated.len()));
            assert!(truncated.starts_with('a'));
        }
    }

    #[test]
    fn truncation_keeps_messages_within_the_limit() {
        let short = "é".repeat(4);
        assert_eq!(truncate_string(short.clone(), 8), short);
        assert_eq!(truncate_error(short), "é".repeat(4));
    }
}
