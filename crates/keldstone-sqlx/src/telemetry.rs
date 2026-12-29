//! Opt-in SQLx statement and slow-statement logging.
//!
//! Enable the `telemetry` feature and use [`configure_statement_logging`] to
//! apply [`SqlxStatementLogging`] to SQLx connection options. The helper maps
//! Keldstone's [`StatementLogLevel`] values to SQLx's `log::LevelFilter`
//! settings, so applications do not need a direct `log` dependency just to
//! configure SQLx statement logging.
//!
//! # Safe defaults and privacy
//!
//! [`SqlxStatementLogging::default`] is [`SqlxStatementLogging::disabled`]:
//! both statement and slow-statement logging are `Off`. SQLx 0.9.1's own
//! connection defaults log statements at `Debug` and slow statements at `Warn`
//! after one second, so apply the helper's configuration, including the
//! disabled default, to opt out explicitly.
//!
//! SQLx 0.9.1's query logger records the SQL summary and, when it differs, the
//! full SQL text, along with rows affected, rows returned, and elapsed time.
//! Slow-statement events also include the configured threshold. Its query log
//! events do not include bound argument values. That is SQLx's 0.9.1 behavior,
//! not a redaction guarantee from this crate or a promise about other SQLx
//! versions. Keep secrets out of SQL literals, comments, and dynamically
//! interpolated SQL, and review log redaction, access, and retention before
//! enabling statement logging.
//!
//! The helper never logs, never installs a logger, and never formats
//! connection options. Do not format SQLx `ConnectOptions` values with
//! `{:?}`: SQLx 0.9.1 driver option types can render credentials.
//!
//! # Seeing the logs
//!
//! The helper only sets SQLx's per-connection log levels; it does not change
//! global log filtering. SQLx 0.9 emits these events through `tracing` at
//! target [`SQLX_QUERY_LOG_TARGET`] (`sqlx::query`) and also checks the `log`
//! facade. The application's tracing subscriber or `log` logger must enable
//! that target at the configured level. With `keldstone-telemetry` (which reads
//! `RUST_LOG` and otherwise falls back to `info`) or another `EnvFilter`:
//!
//! ```text
//! RUST_LOG=info,sqlx::query=debug
//! RUST_LOG=info,sqlx::query=warn
//! ```
//!
//! Use [`SQLX_QUERY_LOG_TARGET`] when constructing filters instead of
//! repeating the target string. Enabling a level here does not bypass a
//! subscriber that suppresses the target.
//!
//! Statement and slow-statement levels are independent. A statement that
//! exceeds the slow threshold is logged at the slow level only; leaving the
//! slow level `Off` suppresses slow-statement events even when statement
//! logging is enabled.
//!
//! # Examples
//!
//! Apply the configuration before creating the pool or connection. These
//! examples are gated on this crate's `sqlite`, `postgres`, or `mysql` feature.
//!
//! SQLite:
//!
//! ```no_run
//! # #[cfg(feature = "sqlite")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::str::FromStr;
//! use std::time::Duration;
//!
//! use keldstone_sqlx::{
//!     SqlxStatementLogging, StatementLogLevel, configure_statement_logging,
//! };
//!
//! let logging = SqlxStatementLogging::default()
//!     .with_statement_level(StatementLogLevel::Debug)
//!     .with_slow_statement_level(StatementLogLevel::Warn, Duration::from_millis(250));
//! let options = configure_statement_logging(
//!     sqlx::sqlite::SqliteConnectOptions::from_str("sqlite://app.db")?
//!         .create_if_missing(true),
//!     &logging,
//! );
//! // Pass `options` to `SqlitePoolOptions::connect_with` or
//! // `Connection::connect_with` before using this connection.
//! # let _ = options;
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "sqlite"))]
//! # fn main() {}
//! ```
//!
//! PostgreSQL:
//!
//! ```no_run
//! # #[cfg(feature = "postgres")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::str::FromStr;
//! use std::time::Duration;
//!
//! use keldstone_sqlx::{
//!     SqlxStatementLogging, StatementLogLevel, configure_statement_logging,
//! };
//!
//! let logging = SqlxStatementLogging::default()
//!     .with_statement_level(StatementLogLevel::Debug)
//!     .with_slow_statement_level(StatementLogLevel::Warn, Duration::from_millis(250));
//! let options = configure_statement_logging(
//!     sqlx::postgres::PgConnectOptions::from_str("postgres://localhost/app")?,
//!     &logging,
//! );
//! // Pass `options` to `PgPoolOptions::connect_with` or
//! // `Connection::connect_with` before using this connection.
//! # let _ = options;
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "postgres"))]
//! # fn main() {}
//! ```
//!
//! MySQL:
//!
//! ```no_run
//! # #[cfg(feature = "mysql")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::str::FromStr;
//! use std::time::Duration;
//!
//! use keldstone_sqlx::{
//!     SqlxStatementLogging, StatementLogLevel, configure_statement_logging,
//! };
//!
//! let logging = SqlxStatementLogging::default()
//!     .with_statement_level(StatementLogLevel::Debug)
//!     .with_slow_statement_level(StatementLogLevel::Warn, Duration::from_millis(250));
//! let options = configure_statement_logging(
//!     sqlx::mysql::MySqlConnectOptions::from_str("mysql://localhost/app")?,
//!     &logging,
//! );
//! // Pass `options` to `MySqlPoolOptions::connect_with` or
//! // `Connection::connect_with` before using this connection.
//! # let _ = options;
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "mysql"))]
//! # fn main() {}
//! ```

use std::time::Duration;

use sqlx::ConnectOptions;

/// Log target used by SQLx 0.9 for executed-statement events.
pub const SQLX_QUERY_LOG_TARGET: &str = "sqlx::query";

/// Severity for SQLx statement and slow-statement logs.
///
/// The variants map one-to-one to `log::LevelFilter` values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StatementLogLevel {
    /// Disable this kind of statement logging.
    #[default]
    Off,
    /// Log at `log::Level::Error`.
    Error,
    /// Log at `log::Level::Warn`.
    Warn,
    /// Log at `log::Level::Info`.
    Info,
    /// Log at `log::Level::Debug`.
    Debug,
    /// Log at `log::Level::Trace`.
    Trace,
}

impl StatementLogLevel {
    const fn as_filter(self) -> log::LevelFilter {
        match self {
            Self::Off => log::LevelFilter::Off,
            Self::Error => log::LevelFilter::Error,
            Self::Warn => log::LevelFilter::Warn,
            Self::Info => log::LevelFilter::Info,
            Self::Debug => log::LevelFilter::Debug,
            Self::Trace => log::LevelFilter::Trace,
        }
    }
}

/// SQLx statement and slow-statement logging settings.
///
/// The default is disabled. Configure it before creating the pool or
/// connection, then pass it to [`configure_statement_logging`]. Statement
/// logging applies to every executed statement; slow-statement logging takes
/// over only when a statement's duration reaches
/// [`slow_threshold`](Self::slow_threshold).
///
/// Statement logs can contain SQL text and row counts. See the
/// statement-logging section in the crate documentation for the privacy and
/// redaction guidance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SqlxStatementLogging {
    statement_level: StatementLogLevel,
    slow_statement_level: StatementLogLevel,
    slow_threshold: Duration,
}

impl SqlxStatementLogging {
    /// Statement and slow-statement logging disabled, with a one-second slow
    /// threshold ready for [`with_slow_statement_level`](Self::with_slow_statement_level).
    ///
    /// This is the default and is intended to override SQLx's own connection
    /// defaults when applied with [`configure_statement_logging`].
    pub const fn disabled() -> Self {
        Self {
            statement_level: StatementLogLevel::Off,
            slow_statement_level: StatementLogLevel::Off,
            slow_threshold: Duration::from_secs(1),
        }
    }

    /// Log every statement at `level`.
    ///
    /// This does not enable slow-statement logging; configure that separately
    /// with [`with_slow_statement_level`](Self::with_slow_statement_level).
    pub const fn with_statement_level(mut self, level: StatementLogLevel) -> Self {
        self.statement_level = level;
        self
    }

    /// Log statements whose duration reaches `threshold` at `level`.
    ///
    /// A zero threshold makes every statement satisfy the slow check. The slow
    /// level replaces the statement level for those statements, so an `Off`
    /// slow level suppresses slow-statement events even when normal statement
    /// logging is enabled.
    pub const fn with_slow_statement_level(
        mut self,
        level: StatementLogLevel,
        threshold: Duration,
    ) -> Self {
        self.slow_statement_level = level;
        self.slow_threshold = threshold;
        self
    }

    /// Level used for normal statement logging.
    pub const fn statement_level(self) -> StatementLogLevel {
        self.statement_level
    }

    /// Level used for slow-statement logging.
    pub const fn slow_statement_level(self) -> StatementLogLevel {
        self.slow_statement_level
    }

    /// Duration at or above which a statement is treated as slow.
    pub const fn slow_threshold(self) -> Duration {
        self.slow_threshold
    }
}

impl Default for SqlxStatementLogging {
    fn default() -> Self {
        Self::disabled()
    }
}

/// Apply statement logging settings to SQLx connection options.
///
/// This always applies both the statement and slow-statement settings, so
/// applying [`SqlxStatementLogging::default`] disables SQLx's own default
/// statement logging. Call it before creating a pool or connection from the
/// returned options. It only changes those connection options: it does not
/// install a logger, alter global filter levels, inject spans, or execute or
/// change queries.
///
/// # Examples
///
/// ```no_run
/// # #[cfg(feature = "sqlite")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use std::str::FromStr;
/// use std::time::Duration;
///
/// use keldstone_sqlx::{
///     SqlxStatementLogging, StatementLogLevel, configure_statement_logging,
/// };
///
/// let logging = SqlxStatementLogging::default()
///     .with_statement_level(StatementLogLevel::Info)
///     .with_slow_statement_level(StatementLogLevel::Warn, Duration::from_millis(500));
/// let options = configure_statement_logging(
///     sqlx::sqlite::SqliteConnectOptions::from_str("sqlite://app.db")?,
///     &logging,
/// );
/// # let _ = options;
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "sqlite"))]
/// # fn main() {}
/// ```
#[must_use = "the returned SQLx connection options must be used to create connections"]
pub fn configure_statement_logging<O>(options: O, config: &SqlxStatementLogging) -> O
where
    O: ConnectOptions,
{
    options
        .log_statements(config.statement_level.as_filter())
        .log_slow_statements(
            config.slow_statement_level.as_filter(),
            config.slow_threshold,
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_disabled() {
        let config = SqlxStatementLogging::default();
        assert_eq!(config, SqlxStatementLogging::disabled());
        assert_eq!(config.statement_level(), StatementLogLevel::Off);
        assert_eq!(config.slow_statement_level(), StatementLogLevel::Off);
        assert_eq!(config.slow_threshold(), Duration::from_secs(1));
        assert_eq!(StatementLogLevel::default(), StatementLogLevel::Off);
    }

    #[test]
    fn builder_sets_levels_and_threshold() {
        let config = SqlxStatementLogging::default()
            .with_statement_level(StatementLogLevel::Debug)
            .with_slow_statement_level(StatementLogLevel::Warn, Duration::from_millis(250));
        assert_eq!(config.statement_level(), StatementLogLevel::Debug);
        assert_eq!(config.slow_statement_level(), StatementLogLevel::Warn);
        assert_eq!(config.slow_threshold(), Duration::from_millis(250));

        let slow_only = SqlxStatementLogging::default()
            .with_slow_statement_level(StatementLogLevel::Info, Duration::ZERO);
        assert_eq!(slow_only.statement_level(), StatementLogLevel::Off);
        assert_eq!(slow_only.slow_statement_level(), StatementLogLevel::Info);
        assert_eq!(slow_only.slow_threshold(), Duration::ZERO);
    }

    #[test]
    fn levels_map_to_log_filters() {
        let cases = [
            (StatementLogLevel::Off, log::LevelFilter::Off),
            (StatementLogLevel::Error, log::LevelFilter::Error),
            (StatementLogLevel::Warn, log::LevelFilter::Warn),
            (StatementLogLevel::Info, log::LevelFilter::Info),
            (StatementLogLevel::Debug, log::LevelFilter::Debug),
            (StatementLogLevel::Trace, log::LevelFilter::Trace),
        ];
        for (level, filter) in cases {
            assert_eq!(level.as_filter(), filter);
        }
    }
}
