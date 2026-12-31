//! Explicit recovery of deliveries whose jobs were never recorded.

/// Default number of deliveries examined by one reconciliation call.
pub const DEFAULT_DELIVERY_RECONCILIATION_LIMIT: usize = 100;

/// Hard upper bound for the number of deliveries examined by one
/// reconciliation call.
pub const MAX_DELIVERY_RECONCILIATION_LIMIT: usize = 1_000;

/// Outcome of one bounded dispatch reconciliation call.
///
/// Reconciliation is an explicit recovery operation for the narrow crash
/// window between inserting a delivery record and recording the id of the job
/// that will deliver it. It is not a scheduler or a retry loop: call it from
/// the application's own maintenance loop, periodically or after a process
/// restart, and inspect the report to decide whether to run it again.
///
/// A call examines at most the requested number of non-terminal deliveries
/// that have no recorded job id (a bounded scan, oldest first). It never
/// changes terminal deliveries, never deletes rows, and never invokes the
/// delivery worker synchronously. Enqueueing uses the delivery id as the jobs
/// unique key, so repeated or concurrent calls do not create another active
/// job for the same delivery on backends that honor unique keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliveryReconciliationReport {
    /// Non-terminal deliveries without a job id returned by this call's
    /// bounded scan.
    pub examined: u64,
    /// Deliveries for which a job was enqueued and its id was recorded.
    pub requeued: u64,
    /// Deliveries whose enqueue or job-id update failed. They remain
    /// non-terminal without a job id and are eligible for a later call.
    pub failed: u64,
    /// Deliveries skipped because another actor changed them (completed or
    /// recorded a job id) between the scan and the update.
    pub skipped: u64,
    /// Whether the scan returned its full limit. When true, more eligible
    /// deliveries may remain; run reconciliation again to continue.
    pub limit_reached: bool,
}

impl DeliveryReconciliationReport {
    /// Total number of deliveries that were observed without a job id but
    /// were not requeued by this call.
    pub fn not_requeued(&self) -> u64 {
        self.failed.saturating_add(self.skipped)
    }
}
