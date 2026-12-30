//! Opt-in pool saturation and database readiness helpers.
//!
//! Enable the `readiness` feature. The helpers are generic over the SQLx
//! driver and do not add a dependency or change pool behavior. They are
//! designed to be used from application readiness handlers such as
//! `keldstone::Health::check_async`.
//!
//! - [`PoolSaturation::from_pool`] takes a synchronous, secret-free snapshot
//!   of pool capacity and current use.
//! - [`check_pool_readiness`] returns a classified readiness result. It skips
//!   the connection probe when the pool is already at or above the configured
//!   saturation threshold, so a saturated pool is not made worse by readiness
//!   probes. Before declaring saturation it gives recently returned connections
//!   a short grace window to become idle again; otherwise it runs a `SELECT 1`
//!   connectivity probe through the pool.
//!
//! Neither helper records or returns SQL text, connection URLs, credentials, or
//! database error messages. Probe failures are reduced to
//! [`SqlxErrorClass`].
//!
//! # Health integration
//!
//! ```no_run
//! # #[cfg(feature = "sqlite")]
//! # async fn example(database: keldstone_sqlx::Database<sqlx::Sqlite>) {
//! use std::time::Duration;
//!
//! use keldstone::Health;
//! use keldstone_sqlx::{PoolReadinessPolicy, check_pool_readiness};
//!
//! let pool = database.pool().clone();
//! let health = Health::new()
//!     .check_async("database", move || {
//!         let pool = pool.clone();
//!         async move {
//!             check_pool_readiness(&pool, PoolReadinessPolicy::default())
//!                 .await
//!                 .is_ready()
//!         }
//!     })
//!     .with_async_timeout(Duration::from_secs(2));
//! # let _ = health;
//! # }
//! # fn main() {}
//! ```
//!
//! `Health` applies its own timeout to asynchronous checks. Direct calls to
//! [`check_pool_readiness`] are bounded by SQLx's pool acquire timeout and by
//! the application's surrounding runtime timeout, if any.

use std::time::Duration;

use sqlx::{Database as SqlxDatabase, Pool};

use crate::SqlxErrorClass;

/// Default utilization percentage at or above which the pool is "saturated".
pub const DEFAULT_SATURATION_THRESHOLD_PERCENT: u8 = 90;

const SATURATION_GRACE: Duration = Duration::from_millis(10);

/// Snapshot of SQLx pool capacity and current use.
///
/// All values are numeric or boolean and safe to log. The snapshot is a
/// point-in-time observation; it is not a reservation or a guarantee about the
/// next acquisition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolSaturation {
    size: u32,
    idle: u32,
    max_connections: u32,
    closed: bool,
}

impl PoolSaturation {
    /// Take a snapshot of an application-owned pool.
    pub fn from_pool<DB>(pool: &Pool<DB>) -> Self
    where
        DB: SqlxDatabase,
    {
        Self {
            size: pool.size(),
            idle: u32::try_from(pool.num_idle()).unwrap_or(u32::MAX),
            max_connections: pool.options().get_max_connections(),
            closed: pool.is_closed(),
        }
    }

    /// Connections currently open in the pool (idle and checked out).
    pub const fn size(self) -> u32 {
        self.size
    }

    /// Connections currently idle in the pool.
    pub const fn idle(self) -> u32 {
        self.idle
    }

    /// Connections currently checked out or otherwise not idle.
    pub const fn in_use(self) -> u32 {
        self.size.saturating_sub(self.idle)
    }

    /// Pool maximum configured by the application.
    pub const fn max_connections(self) -> u32 {
        self.max_connections
    }

    /// Whether the pool was closed when the snapshot was taken.
    pub const fn is_closed(self) -> bool {
        self.closed
    }

    /// Utilization percentage rounded down, clamped to `0..=100`.
    ///
    /// A pool with no configured maximum is reported as fully utilized.
    pub const fn utilization_percent(self) -> u8 {
        if self.max_connections == 0 {
            return 100;
        }
        let percent = (self.in_use() as u64 * 100) / self.max_connections as u64;
        if percent > 100 { 100 } else { percent as u8 }
    }

    /// Whether every configured connection is currently in use.
    pub const fn is_saturated(self) -> bool {
        self.max_connections > 0 && self.in_use() >= self.max_connections
    }
}

/// Policy controlling when pool utilization is treated as saturated.
///
/// The default threshold is [`DEFAULT_SATURATION_THRESHOLD_PERCENT`] (90).
/// At or above the threshold, [`check_pool_readiness`] reports
/// [`PoolReadinessState::Saturated`] without issuing the connectivity probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolReadinessPolicy {
    saturation_threshold_percent: u8,
}

impl PoolReadinessPolicy {
    /// Create a policy with the threshold clamped to `1..=100`.
    pub const fn new(saturation_threshold_percent: u8) -> Self {
        let saturation_threshold_percent = if saturation_threshold_percent < 1 {
            1
        } else if saturation_threshold_percent > 100 {
            100
        } else {
            saturation_threshold_percent
        };
        Self {
            saturation_threshold_percent,
        }
    }

    /// Utilization percentage at or above which the pool is saturated.
    pub const fn saturation_threshold_percent(self) -> u8 {
        self.saturation_threshold_percent
    }
}

impl Default for PoolReadinessPolicy {
    fn default() -> Self {
        Self::new(DEFAULT_SATURATION_THRESHOLD_PERCENT)
    }
}

/// Classified result of a database readiness check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolReadinessState {
    /// The pool was open, under the saturation threshold, and the probe
    /// succeeded.
    Ready,
    /// Utilization was at or above the configured threshold; the probe was
    /// skipped.
    Saturated,
    /// The pool was closed.
    Closed,
    /// The connectivity probe failed.
    ProbeFailed,
}

/// Readiness result and the pool snapshot it was based on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolReadiness {
    state: PoolReadinessState,
    saturation: PoolSaturation,
    error_class: Option<SqlxErrorClass>,
}

impl PoolReadiness {
    const fn new(
        state: PoolReadinessState,
        saturation: PoolSaturation,
        error_class: Option<SqlxErrorClass>,
    ) -> Self {
        Self {
            state,
            saturation,
            error_class,
        }
    }

    /// Whether the database is ready for traffic.
    pub const fn is_ready(self) -> bool {
        matches!(self.state, PoolReadinessState::Ready)
    }

    /// Classified readiness state.
    pub const fn state(self) -> PoolReadinessState {
        self.state
    }

    /// Pool capacity snapshot used for this decision.
    pub const fn saturation(self) -> PoolSaturation {
        self.saturation
    }

    /// Safe error class when the probe failed; never the error message.
    pub const fn error_class(self) -> Option<SqlxErrorClass> {
        self.error_class
    }
}

/// Check whether a pool is ready for database traffic.
///
/// The check returns [`PoolReadinessState::Closed`] for a closed pool. When
/// [`PoolSaturation::utilization_percent`] is at or above the policy threshold,
/// it waits a short grace interval for a just-dropped connection to return to
/// the idle list and takes a fresh snapshot. If the pool is still saturated it
/// returns [`PoolReadinessState::Saturated`] without probing; this is expected
/// for a deliberately single-connection pool while that connection is checked
/// out. Otherwise it runs `SELECT 1` through the pool; success is
/// [`PoolReadinessState::Ready`] and failure is
/// [`PoolReadinessState::ProbeFailed`] with a safe [`SqlxErrorClass`].
///
/// This is an explicit helper: it does not register a `Health` check, install a
/// probe task, or alter pool configuration. See the module documentation for a
/// `Health::check_async` integration example.
pub async fn check_pool_readiness<DB>(pool: &Pool<DB>, policy: PoolReadinessPolicy) -> PoolReadiness
where
    DB: SqlxDatabase,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    let mut saturation = PoolSaturation::from_pool(pool);
    if saturation.is_closed() {
        return PoolReadiness::new(PoolReadinessState::Closed, saturation, None);
    }
    if saturation.utilization_percent() >= policy.saturation_threshold_percent() {
        tokio::time::sleep(SATURATION_GRACE).await;
        saturation = PoolSaturation::from_pool(pool);
        if saturation.is_closed() {
            return PoolReadiness::new(PoolReadinessState::Closed, saturation, None);
        }
        if saturation.utilization_percent() >= policy.saturation_threshold_percent() {
            return PoolReadiness::new(PoolReadinessState::Saturated, saturation, None);
        }
    }
    match sqlx::query("SELECT 1").execute(pool).await {
        Ok(_) => PoolReadiness::new(PoolReadinessState::Ready, saturation, None),
        Err(error) => PoolReadiness::new(
            PoolReadinessState::ProbeFailed,
            saturation,
            Some(SqlxErrorClass::from_sqlx(&error)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_clamps_thresholds_and_defaults_to_ninety_percent() {
        assert_eq!(
            PoolReadinessPolicy::default().saturation_threshold_percent(),
            DEFAULT_SATURATION_THRESHOLD_PERCENT
        );
        assert_eq!(
            PoolReadinessPolicy::new(0).saturation_threshold_percent(),
            1
        );
        assert_eq!(
            PoolReadinessPolicy::new(255).saturation_threshold_percent(),
            100
        );
        assert_eq!(
            PoolReadinessPolicy::new(75).saturation_threshold_percent(),
            75
        );
    }

    #[test]
    fn saturation_math_is_bounded() {
        let half = PoolSaturation {
            size: 3,
            idle: 1,
            max_connections: 4,
            closed: false,
        };
        assert_eq!(half.in_use(), 2);
        assert_eq!(half.utilization_percent(), 50);
        assert!(!half.is_saturated());

        let full = PoolSaturation {
            size: 4,
            idle: 0,
            max_connections: 4,
            closed: false,
        };
        assert_eq!(full.utilization_percent(), 100);
        assert!(full.is_saturated());

        let over_capacity = PoolSaturation {
            size: 5,
            idle: 0,
            max_connections: 4,
            closed: false,
        };
        assert_eq!(over_capacity.utilization_percent(), 100);

        let unconfigured = PoolSaturation {
            size: 0,
            idle: 0,
            max_connections: 0,
            closed: false,
        };
        assert_eq!(unconfigured.utilization_percent(), 100);
        assert!(!unconfigured.is_saturated());
    }
}
