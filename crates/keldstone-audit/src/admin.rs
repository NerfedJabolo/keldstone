//! Administrative audit service without an HTTP or authentication dependency.
//!
//! This crate intentionally does not depend on Keldstone's auth or organization
//! crates: those crates optionally depend on `keldstone-audit`, so depending
//! back on them would create a package cycle. Applications mount their own
//! admin routes, verify the current user and organization role, and then call
//! [`AuditAdminService`]. See the crate documentation and README for the route
//! integration contract.

use std::io::Write;

use crate::{
    AuditActor, AuditEvent, AuditExportOptions, AuditExportSummary, AuditLog, AuditOutcome,
    AuditPage, AuditQuery, AuditResult, RetentionPolicy, RetentionReport,
};

/// Admin-facing audit operations with explicit audit-of-operation events.
///
/// Access control is deliberately outside this type. The application must
/// authenticate the caller (for example with `keldstone-auth-session`'s
/// `CurrentUser`) and authorize the audit-admin role or organization
/// permission before calling any method. [`AuditAdminService::list`] returns
/// matching stored events, so it exposes audit data; protect it accordingly.
///
/// Retention and export are recorded back into the same log with these action
/// names:
///
/// - `audit.retention.apply` with the policy and, on success, removal counts.
/// - `audit.export` with the format and, on success, event/byte counts.
///
/// Recording follows [`AuditLog::record`] semantics and does not fail the
/// operation if the audit append itself fails.
#[derive(Clone)]
pub struct AuditAdminService {
    log: AuditLog,
}

impl AuditAdminService {
    /// Create an admin service around an existing audit log.
    pub fn new(log: AuditLog) -> Self {
        Self { log }
    }

    /// Borrow the underlying audit log.
    pub fn log(&self) -> &AuditLog {
        &self.log
    }

    /// Return one filtered, paginated page of events.
    pub async fn list(&self, query: AuditQuery) -> AuditResult<AuditPage> {
        self.log.query(query).await
    }

    /// Export matching events and record an `audit.export` event.
    ///
    /// The export event is appended after the export completes, so it is not
    /// part of the data just written. On a failed export the event records a
    /// failure outcome; the original error is returned unchanged.
    pub async fn export<W: Write>(
        &self,
        actor: AuditActor,
        query: AuditQuery,
        options: AuditExportOptions,
        writer: &mut W,
    ) -> AuditResult<AuditExportSummary> {
        let format = options.format();
        let result = self.log.export(query, options, writer).await;
        let outcome = if result.is_ok() {
            AuditOutcome::Success
        } else {
            AuditOutcome::Failure
        };
        let mut event = AuditEvent::new(actor, "audit.export", outcome)
            .with_metadata("format", format.as_str());
        if let Ok(summary) = &result {
            event = event
                .with_metadata("events", summary.events.to_string())
                .with_metadata("bytes", summary.bytes.to_string());
        }
        self.log.record(event).await;
        result
    }

    /// Apply a retention policy and record an `audit.retention.apply` event.
    ///
    /// The event records the policy and, on success, the returned counts. The
    /// supplied policy is run exactly once; the audit event itself is appended
    /// after the retention operation and is therefore not removed by that same
    /// run (it may be removed by a later retention run).
    pub async fn apply_retention(
        &self,
        actor: AuditActor,
        policy: RetentionPolicy,
    ) -> AuditResult<RetentionReport> {
        let result = self.log.apply_retention(policy).await;
        let outcome = if result.is_ok() {
            AuditOutcome::Success
        } else {
            AuditOutcome::Failure
        };
        let mut event = AuditEvent::new(actor, "audit.retention.apply", outcome);
        if let Some(older_than) = policy.older_than_timestamp() {
            event = event.with_metadata("older_than", older_than.to_string());
        }
        if let Some(keep_newest) = policy.max_events() {
            event = event.with_metadata("keep_newest", keep_newest.to_string());
        }
        if let Ok(report) = &result {
            event = event
                .with_metadata("removed", report.removed.to_string())
                .with_metadata("removed_by_age", report.removed_by_age.to_string())
                .with_metadata("removed_by_count", report.removed_by_count.to_string())
                .with_metadata("remaining", report.remaining.to_string());
        }
        self.log.record(event).await;
        result
    }
}

impl From<AuditLog> for AuditAdminService {
    fn from(log: AuditLog) -> Self {
        Self::new(log)
    }
}
