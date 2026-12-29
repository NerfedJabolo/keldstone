//! Injectable clock abstraction for deterministic tests.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Wall-clock and monotonic time source.
pub trait Clock: Send + Sync + 'static {
    /// Current wall-clock time.
    fn now(&self) -> SystemTime;

    /// Monotonic time elapsed since the clock's origin.
    fn monotonic(&self) -> Duration;

    /// Current Unix time in seconds.
    fn now_unix(&self) -> u64 {
        self.now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }
}

/// Clock backed by the operating system.
#[derive(Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemClock {
    /// Create a system clock with a fresh monotonic origin.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn monotonic(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// Manually advanced clock for deterministic tests.
#[derive(Clone)]
pub struct ManualClock {
    origin: SystemTime,
    state: Arc<Mutex<Duration>>,
}

impl ManualClock {
    /// Create a clock starting at `origin` with zero monotonic time.
    pub fn new(origin: SystemTime) -> Self {
        Self {
            origin,
            state: Arc::new(Mutex::new(Duration::ZERO)),
        }
    }

    /// Create a clock starting at the Unix epoch.
    pub fn unix_epoch() -> Self {
        Self::new(UNIX_EPOCH)
    }

    /// Advance both wall and monotonic time.
    pub fn advance(&self, amount: Duration) {
        if let Ok(mut elapsed) = self.state.lock() {
            *elapsed = elapsed.saturating_add(amount);
        }
    }

    /// Set monotonic elapsed time and align wall time to the same origin offset.
    pub fn set_elapsed(&self, elapsed: Duration) {
        if let Ok(mut current) = self.state.lock() {
            *current = elapsed;
        }
    }
}

impl Clock for ManualClock {
    fn now(&self) -> SystemTime {
        self.origin
            .checked_add(self.monotonic())
            .unwrap_or(self.origin)
    }

    fn monotonic(&self) -> Duration {
        self.state
            .lock()
            .map(|elapsed| *elapsed)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_advances_both_time_sources() {
        let clock = ManualClock::unix_epoch();
        assert_eq!(clock.now_unix(), 0);
        clock.advance(Duration::from_secs(90));
        assert_eq!(clock.now_unix(), 90);
        assert_eq!(clock.monotonic(), Duration::from_secs(90));
    }

    #[test]
    fn system_clock_is_usable_as_trait_object() {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        assert!(clock.monotonic() <= Duration::from_secs(1));
        assert!(clock.now_unix() > 1_500_000_000);
    }
}
