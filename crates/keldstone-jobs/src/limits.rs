//! Per-queue concurrency and rate controls passed to backend claims.

use crate::{JobError, JobResult};

/// Queue names in control records stay within the SQL schema width.
const MAX_QUEUE_CONTROL_NAME_BYTES: usize = 255;

/// Per-queue controls requested by a worker claim.
#[derive(Debug, Clone, Default)]
pub(crate) struct QueueControls {
    limits: Vec<QueueLimit>,
}

/// The concurrency and/or rate policy for one queue.
#[derive(Debug, Clone)]
pub(crate) struct QueueLimit {
    pub(crate) queue: String,
    pub(crate) concurrency: Option<u32>,
    pub(crate) rate: Option<RateLimitSpec>,
}

/// A fixed-window job-start rate limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RateLimitSpec {
    pub(crate) max_jobs: u32,
    pub(crate) interval_ms: i64,
}

impl RateLimitSpec {
    /// Start of the fixed window containing `now_ms`.
    pub(crate) fn window_start(&self, now_ms: i64) -> i64 {
        now_ms - now_ms.rem_euclid(self.interval_ms)
    }
}

/// Count stored in a fixed window, resetting when the window or interval changed.
///
/// Backends persist `(window_start, window_ms, count)` and call this to decide
/// whether the stored count applies to the current window.
pub(crate) fn rate_count_in_window(
    stored_window_start: i64,
    stored_window_ms: i64,
    stored_count: i64,
    spec: RateLimitSpec,
    now_ms: i64,
) -> i64 {
    if stored_window_start == spec.window_start(now_ms) && stored_window_ms == spec.interval_ms {
        stored_count.max(0)
    } else {
        0
    }
}

impl QueueControls {
    /// Look up controls for a queue.
    pub(crate) fn for_queue(&self, queue: &str) -> Option<&QueueLimit> {
        self.limits.iter().find(|limit| limit.queue == queue)
    }

    /// Replace the concurrency limit for a queue, keeping any rate limit.
    pub(crate) fn set_concurrency(&mut self, queue: &str, concurrency: u32) {
        self.entry(queue).concurrency = Some(concurrency);
    }

    /// Replace the rate limit for a queue, keeping any concurrency limit.
    pub(crate) fn set_rate(&mut self, queue: &str, rate: RateLimitSpec) {
        self.entry(queue).rate = Some(rate);
    }

    fn entry(&mut self, queue: &str) -> &mut QueueLimit {
        if let Some(index) = self.limits.iter().position(|limit| limit.queue == queue) {
            return &mut self.limits[index];
        }
        self.limits.push(QueueLimit {
            queue: queue.to_owned(),
            concurrency: None,
            rate: None,
        });
        self.limits
            .last_mut()
            .expect("a queue limit was just inserted")
    }
}

/// Validate a queue name used by a queue control.
pub(crate) fn validate_queue_name(queue: &str) -> JobResult<()> {
    if queue.trim().is_empty() {
        return Err(JobError::new(
            "queue name for a queue limit must not be empty",
        ));
    }
    if queue.len() > MAX_QUEUE_CONTROL_NAME_BYTES {
        return Err(JobError::new(format!(
            "queue name for a queue limit must be at most {MAX_QUEUE_CONTROL_NAME_BYTES} bytes"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{RateLimitSpec, rate_count_in_window};

    fn rate(max_jobs: u32, interval_ms: i64) -> RateLimitSpec {
        RateLimitSpec {
            max_jobs,
            interval_ms,
        }
    }

    #[test]
    fn fixed_windows_align_to_interval_boundaries() {
        let limit = rate(2, 1_000);
        assert_eq!(limit.window_start(0), 0);
        assert_eq!(limit.window_start(999), 0);
        assert_eq!(limit.window_start(1_000), 1_000);
        assert_eq!(limit.window_start(1_999), 1_000);
        assert_eq!(limit.window_start(2_000), 2_000);
    }

    #[test]
    fn stored_counts_only_apply_to_the_same_window_and_interval() {
        let limit = rate(2, 1_000);
        assert_eq!(rate_count_in_window(1_000, 1_000, 2, limit, 1_500), 2);
        assert_eq!(rate_count_in_window(0, 1_000, 2, limit, 1_500), 0);
        assert_eq!(rate_count_in_window(1_000, 999, 2, limit, 1_500), 0);
        assert_eq!(rate_count_in_window(1_000, 1_000, -4, limit, 1_500), 0);
        assert_eq!(
            rate_count_in_window(0, 10_000, 5, rate(1, 10_000), 9_999),
            5
        );
    }

    #[test]
    fn huge_intervals_saturate_into_one_window() {
        let limit = rate(1, i64::MAX);
        assert_eq!(limit.window_start(5_000), 0);
        assert_eq!(rate_count_in_window(0, i64::MAX, 1, limit, 5_000), 1);
    }
}
