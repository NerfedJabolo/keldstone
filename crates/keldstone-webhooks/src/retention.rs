//! Explicit retention rules for terminal webhook delivery records.

use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::model::EndpointId;

/// Default age used by [`DeliveryRetentionPolicy::recommended`]: 30 days.
pub const DEFAULT_DELIVERY_RETENTION_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Default number of newest terminal deliveries retained per endpoint by
/// [`DeliveryRetentionPolicy::recommended`].
pub const DEFAULT_DELIVERY_RETENTION_PER_ENDPOINT: usize = 1_000;

/// Default maximum number of terminal deliveries removed by one purge call.
pub const DEFAULT_DELIVERY_RETENTION_LIMIT: usize = 10_000;

/// Hard upper bound for per-call removals.
pub const MAX_DELIVERY_RETENTION_LIMIT: usize = 100_000;

/// Explicit retention rules for webhook delivery records.
///
/// Retention is never automatic: a dispatcher, store caller, or administrator
/// must invoke [`crate::WebhookStore::purge_deliveries`] (or
/// [`crate::WebhookDispatcher::purge_deliveries`]). Every rule only considers
/// terminal records (`succeeded` and `dead_lettered`). `queued` and `failed`
/// (retrying) records are always protected, even when they are older than the
/// age boundary or beyond the count bound. Endpoint deletion does not cascade
/// to delivery rows, so its terminal history remains eligible for retention
/// until explicitly purged.
///
/// Rules run in a fixed order:
///
/// 1. Remove terminal deliveries created strictly before `older_than`.
/// 2. For each endpoint, keep the newest `keep_newest_per_endpoint` terminal
///    deliveries and remove the rest. Newest is ordered by creation time and
///    then delivery id, both descending.
///
/// An endpoint filter scopes both rules and all report counts. A policy with no
/// rules removes nothing. `max_removals` bounds one call; when the bound stops
/// eligible removals, [`DeliveryRetentionReport::limit_reached`] is set and the
/// caller can run the policy again. Timestamp ties are broken by delivery id.
///
/// The strict age boundary is exclusive: a record created exactly at the cutoff
/// is retained. Count retention is per endpoint, so a busy endpoint cannot
/// evict another endpoint's history. Delivery payloads can contain customer
/// data; choose durations and bounds that fit the application's data policy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliveryRetentionPolicy {
    endpoint_id: Option<EndpointId>,
    older_than: Option<SystemTime>,
    keep_newest_per_endpoint: Option<usize>,
    max_removals: Option<usize>,
}

impl DeliveryRetentionPolicy {
    /// Create an empty policy. Applying it removes nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create the recommended default policy for `now`: remove terminal
    /// deliveries older than [`DEFAULT_DELIVERY_RETENTION_AGE`] (30 days) and
    /// keep at most [`DEFAULT_DELIVERY_RETENTION_PER_ENDPOINT`] newest terminal
    /// deliveries per endpoint.
    ///
    /// If subtracting the default age would overflow `SystemTime`, the age
    /// rule is omitted and only the count bound applies. The per-call removal
    /// limit defaults to [`DEFAULT_DELIVERY_RETENTION_LIMIT`]. This policy is
    /// only the recommended starting point; it still must be applied
    /// explicitly.
    pub fn recommended(now: SystemTime) -> Self {
        Self {
            older_than: now.checked_sub(DEFAULT_DELIVERY_RETENTION_AGE),
            keep_newest_per_endpoint: Some(DEFAULT_DELIVERY_RETENTION_PER_ENDPOINT),
            ..Self::default()
        }
    }

    /// Remove terminal deliveries created strictly before `cutoff`.
    pub fn older_than(mut self, cutoff: SystemTime) -> Self {
        self.older_than = Some(cutoff);
        self
    }

    /// Keep at most this many newest terminal deliveries per endpoint.
    ///
    /// `0` removes every terminal delivery in scope, subject to age ordering,
    /// the endpoint filter, and `max_removals`.
    pub fn keep_newest_per_endpoint(mut self, count: usize) -> Self {
        self.keep_newest_per_endpoint = Some(count);
        self
    }

    /// Restrict retention to one endpoint.
    pub fn endpoint(mut self, endpoint_id: EndpointId) -> Self {
        self.endpoint_id = Some(endpoint_id);
        self
    }

    /// Bound the number of terminal deliveries removed by one call.
    ///
    /// The effective value is clamped to
    /// `1..=MAX_DELIVERY_RETENTION_LIMIT`. The default is
    /// [`DEFAULT_DELIVERY_RETENTION_LIMIT`].
    pub fn max_removals(mut self, count: usize) -> Self {
        self.max_removals = Some(count);
        self
    }

    /// Exclusive age boundary, when configured.
    pub fn older_than_cutoff(&self) -> Option<SystemTime> {
        self.older_than
    }

    /// Per-endpoint terminal count bound, when configured.
    pub fn per_endpoint_limit(&self) -> Option<usize> {
        self.keep_newest_per_endpoint
    }

    /// Endpoint scope, when configured.
    pub fn endpoint_id(&self) -> Option<&EndpointId> {
        self.endpoint_id.as_ref()
    }

    /// Effective per-call removal limit.
    pub fn max_removals_count(&self) -> usize {
        self.max_removals
            .unwrap_or(DEFAULT_DELIVERY_RETENTION_LIMIT)
            .clamp(1, MAX_DELIVERY_RETENTION_LIMIT)
    }

    /// Whether the policy has no removal rules.
    ///
    /// The removal limit and endpoint scope are not rules; a policy with only
    /// a scope or limit still removes nothing.
    pub fn is_empty(&self) -> bool {
        self.older_than.is_none() && self.keep_newest_per_endpoint.is_none()
    }
}

/// Counts returned by an explicit delivery retention run.
///
/// Counts are limited to the policy's endpoint scope. `remaining_terminal` and
/// `retained_in_flight` describe the rows in scope after the run. Concurrent
/// writers can change the final row count after these values are read; the
/// in-memory store serializes the operation, while SQLx stores read counts in
/// the same transaction as the deletions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DeliveryRetentionReport {
    /// Total terminal deliveries removed, equal to
    /// `removed_by_age + removed_by_count`.
    pub removed: u64,
    /// Terminal deliveries removed by the age rule.
    pub removed_by_age: u64,
    /// Terminal deliveries removed by the per-endpoint count rule after the
    /// age rule.
    pub removed_by_count: u64,
    /// Terminal deliveries remaining in scope after retention.
    pub remaining_terminal: u64,
    /// Nonterminal deliveries in scope that retention never removes.
    pub retained_in_flight: u64,
    /// Whether the per-call removal limit stopped eligible removals. More
    /// matching terminal deliveries may remain.
    pub limit_reached: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommended_policy_uses_documented_defaults() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(400 * 24 * 60 * 60);
        let policy = DeliveryRetentionPolicy::recommended(now);
        assert_eq!(
            policy.older_than_cutoff(),
            Some(now - DEFAULT_DELIVERY_RETENTION_AGE)
        );
        assert_eq!(
            policy.per_endpoint_limit(),
            Some(DEFAULT_DELIVERY_RETENTION_PER_ENDPOINT)
        );
        assert_eq!(
            policy.max_removals_count(),
            DEFAULT_DELIVERY_RETENTION_LIMIT
        );
        assert!(!policy.is_empty());
        assert!(DeliveryRetentionPolicy::new().is_empty());
        assert_eq!(
            DeliveryRetentionPolicy::new()
                .max_removals(usize::MAX)
                .max_removals_count(),
            MAX_DELIVERY_RETENTION_LIMIT
        );
        assert_eq!(
            DeliveryRetentionPolicy::new()
                .max_removals(0)
                .max_removals_count(),
            1
        );
    }

    #[test]
    fn recommended_policy_can_place_the_age_cutoff_before_the_epoch() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(60);
        let cutoff = DeliveryRetentionPolicy::recommended(now)
            .older_than_cutoff()
            .expect("age cutoff");
        assert!(cutoff < SystemTime::UNIX_EPOCH);
        assert_eq!(cutoff, now - DEFAULT_DELIVERY_RETENTION_AGE);
    }
}
