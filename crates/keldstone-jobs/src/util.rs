//! Time helpers shared by backends.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone_clock::Clock;

#[cfg_attr(
    not(any(feature = "sqlite", feature = "postgres", feature = "mysql")),
    allow(dead_code)
)]
pub(crate) fn now_millis() -> i64 {
    now_millis_with(&keldstone_clock::SystemClock::new())
}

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
