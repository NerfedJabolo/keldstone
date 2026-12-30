//! Opt-in, explicit SQLx query spans.
//!
//! Enable the `spans` feature. SQLx does not expose a global per-query
//! interception hook, so this crate does not wrap query builders or install
//! automatic spans. Instead, application code wraps an explicitly chosen call
//! site with either:
//!
//! - [`QuerySpan`], an RAII guard for queries with custom control flow; or
//! - [`trace_query`], a future wrapper for the common `fetch_*`/`execute` case.
//!
//! Both record the same safe fields:
//!
//! | Field | Source | Default |
//! | --- | --- | --- |
//! | `operation` | Caller label | Low-cardinality query operation such as `select_user` |
//! | `target` | Caller label | Low-cardinality logical target such as `users` |
//! | `db_system` | [`QuerySpan::for_database`] or [`QuerySpan::with_db_system`] | Empty unless supplied |
//! | `duration_ms` | Wall-clock duration when the guard drops | Recorded |
//! | `row_count_class` | [`QuerySpan::record_rows`] | Empty until supplied |
//! | `error_class` | [`QuerySpan::record_error`] | Empty unless supplied |
//! | `outcome` | [`QuerySpan::mark_ok`], [`QuerySpan::record_error`], or drop | `ok`, `error`, or `cancelled` |
//!
//! The helper never accepts SQL text, bound parameter values, connection
//! options, or error messages. SQL text and bound values are not fields of the
//! span, and errors are reduced to [`SqlxErrorClass`]. It also never records an
//! exact row count: [`QuerySpan::record_rows`] stores only a
//! [`RowCountClass`] bucket (`zero`, `one`, `few`, or `many`).
//!
//! # Redaction and retention
//!
//! Calls are opt-in, but the caller labels are still data. Use static,
//! low-cardinality labels (never user input, SQL, email addresses, identifiers,
//! or secrets). The crate does not install a subscriber or exporter and does
//! not control retention; its spans use target [`SQLX_QUERY_SPAN_TARGET`]
//! (`keldstone_sqlx::query`) and `INFO` level, so the application's tracing
//! filter and exporter decide whether they are recorded, where they are sent,
//! and how long they are retained. Review that configuration before enabling
//! spans in production.
//!
//! # Instrumentation behavior
//!
//! [`QuerySpan::start`] creates a span and records fields as they are supplied,
//! but does not enter it, so a guard can be held safely across `.await` points.
//! [`trace_query`] instruments the wrapped future, entering the span on each
//! poll, which lets query-related tracing events inherit the span as their
//! parent. Neither helper changes the SQL, arguments, pool, connection options,
//! or execution path of the wrapped SQLx query.
//!
//! If SQLx statement logging is enabled on the connection, SQLx's own
//! `sqlx::query` events (which may contain SQL text) can be parented to a
//! [`trace_query`] span. Those events are separate from this crate's span
//! fields and follow SQLx's logging rules; the `spans` feature never enables
//! SQLx statement logging.
//!
//! # Examples
//!
//! Using the guard when custom result handling is needed:
//!
//! ```no_run
//! # #[cfg(feature = "sqlite")]
//! # async fn example(pool: &sqlx::SqlitePool) -> Result<(), sqlx::Error> {
//! use keldstone_sqlx::QuerySpan;
//! use sqlx::Sqlite;
//!
//! let mut span = QuerySpan::for_database::<Sqlite>("update_widget", "widgets");
//! let result = sqlx::query("UPDATE widgets SET name = ?1 WHERE id = ?2")
//!     .bind("new name")
//!     .bind(7_i64)
//!     .execute(pool)
//!     .await;
//! match &result {
//!     Ok(result) => {
//!         span.record_rows(result.rows_affected());
//!         span.mark_ok();
//!     }
//!     Err(error) => span.record_error(error),
//! }
//! result.map(|_| ())
//! # }
//! # fn main() {}
//! ```
//!
//! Using the future wrapper:
//!
//! ```no_run
//! # #[cfg(feature = "sqlite")]
//! # async fn example(pool: &sqlx::SqlitePool) -> Result<Option<String>, sqlx::Error> {
//! use keldstone_sqlx::{QuerySpan, trace_query};
//! use sqlx::Sqlite;
//!
//! trace_query(
//!     QuerySpan::for_database::<Sqlite>("select_widget", "widgets"),
//!     sqlx::query_scalar("SELECT name FROM widgets WHERE id = ?1")
//!         .bind(7_i64)
//!         .fetch_optional(pool),
//!     |row| u64::from(row.is_some()),
//! )
//! .await
//! # }
//! # fn main() {}
//! ```

use std::future::Future;
use std::time::Instant;

use tracing::field::Empty;

use crate::SqlxErrorClass;

/// Tracing target for query spans emitted by this crate.
pub const SQLX_QUERY_SPAN_TARGET: &str = "keldstone_sqlx::query";

/// Span name for query spans emitted by this crate.
pub const SQLX_QUERY_SPAN_NAME: &str = "sqlx.query";

/// Low-cardinality bucket for rows returned or affected by a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowCountClass {
    /// No rows were returned or affected.
    Zero,
    /// Exactly one row was returned or affected.
    One,
    /// Between two and ten rows were returned or affected.
    Few,
    /// More than ten rows were returned or affected.
    Many,
}

impl RowCountClass {
    /// Bucket an exact row count.
    pub const fn from_rows(rows: u64) -> Self {
        match rows {
            0 => Self::Zero,
            1 => Self::One,
            2..=10 => Self::Few,
            _ => Self::Many,
        }
    }

    /// Stable, low-cardinality label for the bucket.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::One => "one",
            Self::Few => "few",
            Self::Many => "many",
        }
    }
}

/// Completion outcome recorded on a query span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryOutcome {
    /// The query completed successfully.
    Ok,
    /// The query returned an error.
    Error,
    /// The guard was dropped before an outcome was recorded, usually because
    /// the query future was cancelled.
    Cancelled,
}

impl QueryOutcome {
    /// Stable label for the outcome.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }
}

/// RAII guard that records one safe SQLx query span.
///
/// Create it with [`QuerySpan::start`] or [`QuerySpan::for_database`], record
/// any rows and outcome, and let it drop when the query is finished. Dropping
/// the guard records `duration_ms` and, if no outcome was recorded, marks the
/// query as `cancelled`. The span is not entered; use [`trace_query`] if the
/// wrapped future should execute inside the span.
///
/// The guard deliberately has no SQL, parameter, credential, or error-message
/// API. See the module documentation for redaction and retention guidance.
#[must_use = "the query span is only recorded for as long as the guard is alive"]
pub struct QuerySpan {
    span: tracing::Span,
    started: Instant,
    outcome: Option<QueryOutcome>,
}

impl QuerySpan {
    /// Start a query span for a low-cardinality operation and logical target.
    ///
    /// `operation` and `target` become span fields. Pass static labels such as
    /// `"select_user"` and `"users"`, never SQL text, user input, identifiers,
    /// or secrets. Use [`for_database`](Self::for_database) or
    /// [`with_db_system`](Self::with_db_system) to add the driver name.
    pub fn start(operation: &'static str, target: &'static str) -> Self {
        let span = tracing::info_span!(
            target: SQLX_QUERY_SPAN_TARGET,
            "sqlx.query",
            operation = operation,
            target = target,
            db_system = Empty,
            outcome = Empty,
            row_count_class = Empty,
            error_class = Empty,
            duration_ms = Empty,
        );
        Self {
            span,
            started: Instant::now(),
            outcome: None,
        }
    }

    /// Start a span and record the SQLx driver's [`sqlx::Database::NAME`].
    pub fn for_database<DB>(operation: &'static str, target: &'static str) -> Self
    where
        DB: sqlx::Database,
    {
        Self::start(operation, target).with_db_system(DB::NAME)
    }

    /// Record the driver or database system name as a safe static label.
    ///
    /// Prefer [`for_database`](Self::for_database), which uses SQLx's stable
    /// `Database::NAME`. Do not pass connection URLs or credentials.
    pub fn with_db_system(self, system: &'static str) -> Self {
        self.span.record("db_system", system);
        self
    }

    /// Record the row count as a low-cardinality [`RowCountClass`] bucket.
    ///
    /// The exact count is never stamped onto the span.
    pub fn record_rows(&mut self, rows: u64) {
        self.span
            .record("row_count_class", RowCountClass::from_rows(rows).as_str());
    }

    /// Record a safe [`SqlxErrorClass`] and mark the outcome as an error.
    pub fn record_error(&mut self, error: &sqlx::Error) {
        self.record_error_class(SqlxErrorClass::from_sqlx(error));
    }

    /// Record a safe [`SqlxErrorClass`] and mark the outcome as an error.
    pub fn record_error_class(&mut self, class: SqlxErrorClass) {
        self.outcome = Some(QueryOutcome::Error);
        self.span.record("error_class", class.as_str());
    }

    /// Mark the query as successful. An error recorded earlier is not replaced.
    pub fn mark_ok(&mut self) {
        if self.outcome.is_none() {
            self.outcome = Some(QueryOutcome::Ok);
        }
    }
}

impl Drop for QuerySpan {
    fn drop(&mut self) {
        let outcome = self.outcome.unwrap_or(QueryOutcome::Cancelled);
        self.span.record("outcome", outcome.as_str());
        self.span
            .record("duration_ms", self.started.elapsed().as_secs_f64() * 1000.0);
    }
}

/// Await a SQLx query future inside a [`QuerySpan`], recording safe fields.
///
/// The span is entered for the duration of each poll via `tracing::Instrument`,
/// so tracing events emitted while the query runs can be parented to it. On
/// completion the result's row count is passed to `rows` and only its
/// [`RowCountClass`] is recorded; errors are reduced to their
/// [`SqlxErrorClass`]. The wrapped future is returned unchanged.
///
/// This does not intercept SQLx globally, rewrite SQL, or alter query
/// execution. The caller owns the future and the labels; pass static,
/// low-cardinality labels and never SQL text or secrets.
///
/// # Examples
///
/// ```no_run
/// # #[cfg(feature = "sqlite")]
/// # async fn example(pool: &sqlx::SqlitePool) -> Result<Vec<i64>, sqlx::Error> {
/// use keldstone_sqlx::{QuerySpan, trace_query};
/// use sqlx::Sqlite;
///
/// trace_query(
///     QuerySpan::for_database::<Sqlite>("list_widgets", "widgets"),
///     sqlx::query_scalar("SELECT id FROM widgets").fetch_all(pool),
///     |rows| rows.len() as u64,
/// )
/// .await
/// # }
/// # fn main() {}
/// ```
pub async fn trace_query<T, F, R>(mut span: QuerySpan, query: F, rows: R) -> Result<T, sqlx::Error>
where
    F: Future<Output = Result<T, sqlx::Error>>,
    R: FnOnce(&T) -> u64,
{
    let result = tracing::Instrument::instrument(query, span.span.clone()).await;
    match &result {
        Ok(value) => {
            span.record_rows(rows(value));
            span.mark_ok();
        }
        Err(error) => span.record_error(error),
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_counts_bucket_to_low_cardinality_classes() {
        assert_eq!(RowCountClass::from_rows(0), RowCountClass::Zero);
        assert_eq!(RowCountClass::from_rows(1), RowCountClass::One);
        assert_eq!(RowCountClass::from_rows(2), RowCountClass::Few);
        assert_eq!(RowCountClass::from_rows(10), RowCountClass::Few);
        assert_eq!(RowCountClass::from_rows(11), RowCountClass::Many);
        assert_eq!(RowCountClass::from_rows(u64::MAX), RowCountClass::Many);
        assert_eq!(RowCountClass::Zero.as_str(), "zero");
        assert_eq!(RowCountClass::One.as_str(), "one");
        assert_eq!(RowCountClass::Few.as_str(), "few");
        assert_eq!(RowCountClass::Many.as_str(), "many");
    }

    #[test]
    fn outcomes_use_stable_labels() {
        assert_eq!(QueryOutcome::Ok.as_str(), "ok");
        assert_eq!(QueryOutcome::Error.as_str(), "error");
        assert_eq!(QueryOutcome::Cancelled.as_str(), "cancelled");
    }
}
