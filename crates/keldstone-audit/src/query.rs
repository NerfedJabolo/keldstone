//! Query filters, keyset pagination, and retention policies for audit sinks.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::{AuditActorKind, AuditError, AuditEvent, AuditOutcome, AuditResult};

/// Default number of events returned by a query.
pub const DEFAULT_PAGE_SIZE: usize = 100;

/// Maximum number of events a query may return at once.
pub const MAX_PAGE_SIZE: usize = 1_000;

/// Ordering for audit queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuditOrder {
    /// Newest timestamp first, then event id descending.
    #[default]
    NewestFirst,
    /// Oldest timestamp first, then event id ascending.
    OldestFirst,
}

impl AuditOrder {
    /// Stable string representation used by cursors and admin integrations.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NewestFirst => "newest_first",
            Self::OldestFirst => "oldest_first",
        }
    }
}

/// Position in an ordered audit result set.
///
/// A cursor is a keyset position, not an authorization token. It contains the
/// timestamp, event id, and ordering of the last returned event and is not
/// signed or secret. Treat cursors arriving over the network as untrusted
/// input; every query is still scoped by the application's access checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditCursor {
    timestamp: u64,
    id: String,
    order: AuditOrder,
}

impl AuditCursor {
    /// Create a cursor from explicit ordering coordinates.
    pub fn new(timestamp: u64, id: impl Into<String>, order: AuditOrder) -> Self {
        Self {
            timestamp,
            id: id.into(),
            order,
        }
    }

    /// Timestamp of the last returned event.
    pub fn timestamp(&self) -> u64 {
        self.timestamp
    }

    /// Id of the last returned event.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Ordering the cursor belongs to.
    pub fn order(&self) -> AuditOrder {
        self.order
    }
}

/// Filter and pagination for audit listing.
///
/// Every filter is an exact match. Timestamp bounds are inclusive Unix
/// seconds. The default order is newest first, the default page size is
/// [`DEFAULT_PAGE_SIZE`], and limits are clamped to [`MAX_PAGE_SIZE`].
///
/// The query never selects an event body or request data: the SQLx sink only
/// reads the fixed audit columns, and listings return the stored
/// [`AuditEvent`] fields, including application-supplied metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditQuery {
    actor_kind: Option<AuditActorKind>,
    actor_id: Option<String>,
    action: Option<String>,
    target: Option<String>,
    outcome: Option<AuditOutcome>,
    request_id: Option<String>,
    from_timestamp: Option<u64>,
    to_timestamp: Option<u64>,
    order: AuditOrder,
    limit: usize,
    cursor: Option<AuditCursor>,
}

impl Default for AuditQuery {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditQuery {
    /// Create an unfiltered newest-first query using the default page size.
    pub fn new() -> Self {
        Self {
            actor_kind: None,
            actor_id: None,
            action: None,
            target: None,
            outcome: None,
            request_id: None,
            from_timestamp: None,
            to_timestamp: None,
            order: AuditOrder::NewestFirst,
            limit: DEFAULT_PAGE_SIZE,
            cursor: None,
        }
    }

    /// Filter by actor kind.
    pub fn with_actor_kind(mut self, actor_kind: AuditActorKind) -> Self {
        self.actor_kind = Some(actor_kind);
        self
    }

    /// Filter by exact actor id.
    pub fn with_actor_id(mut self, actor_id: impl Into<String>) -> Self {
        self.actor_id = Some(actor_id.into());
        self
    }

    /// Filter by exact action name.
    pub fn with_action(mut self, action: impl Into<String>) -> Self {
        self.action = Some(action.into());
        self
    }

    /// Filter by exact target identifier.
    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    /// Filter by outcome.
    pub fn with_outcome(mut self, outcome: AuditOutcome) -> Self {
        self.outcome = Some(outcome);
        self
    }

    /// Filter by exact request id.
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }

    /// Include events at or after this Unix second.
    pub fn with_from_timestamp(mut self, timestamp: u64) -> Self {
        self.from_timestamp = Some(timestamp);
        self
    }

    /// Include events at or before this Unix second.
    pub fn with_to_timestamp(mut self, timestamp: u64) -> Self {
        self.to_timestamp = Some(timestamp);
        self
    }

    /// Select newest-first or oldest-first ordering.
    pub fn with_order(mut self, order: AuditOrder) -> Self {
        self.order = order;
        self
    }

    /// Set the page size. Values are clamped to `1..=MAX_PAGE_SIZE`.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit.clamp(1, MAX_PAGE_SIZE);
        self
    }

    /// Continue after a cursor returned by a previous page.
    ///
    /// The cursor ordering must match [`AuditQuery::order`], otherwise the
    /// query fails with a safe validation error.
    pub fn with_cursor(mut self, cursor: AuditCursor) -> Self {
        self.cursor = Some(cursor);
        self
    }

    /// Actor-kind filter, when set.
    pub fn actor_kind(&self) -> Option<AuditActorKind> {
        self.actor_kind
    }

    /// Actor-id filter, when set.
    pub fn actor_id(&self) -> Option<&str> {
        self.actor_id.as_deref()
    }

    /// Action filter, when set.
    pub fn action(&self) -> Option<&str> {
        self.action.as_deref()
    }

    /// Target filter, when set.
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    /// Outcome filter, when set.
    pub fn outcome(&self) -> Option<AuditOutcome> {
        self.outcome
    }

    /// Request-id filter, when set.
    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    /// Inclusive lower timestamp bound, when set.
    pub fn from_timestamp(&self) -> Option<u64> {
        self.from_timestamp
    }

    /// Inclusive upper timestamp bound, when set.
    pub fn to_timestamp(&self) -> Option<u64> {
        self.to_timestamp
    }

    /// Selected ordering.
    pub fn order(&self) -> AuditOrder {
        self.order
    }

    /// Effective page size.
    pub fn limit(&self) -> usize {
        self.limit.clamp(1, MAX_PAGE_SIZE)
    }

    /// Current keyset cursor, when set.
    pub fn cursor(&self) -> Option<&AuditCursor> {
        self.cursor.as_ref()
    }

    pub(crate) fn validate(&self) -> AuditResult<()> {
        if let (Some(from), Some(to)) = (self.from_timestamp, self.to_timestamp)
            && from > to
        {
            return Err(AuditError::new("audit query time range is invalid"));
        }
        if let Some(cursor) = &self.cursor
            && cursor.order != self.order
        {
            return Err(AuditError::new("audit cursor does not match query order"));
        }
        Ok(())
    }
}

/// One page of audit events in the requested order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AuditPage {
    /// Events in the requested order.
    pub events: Vec<AuditEvent>,
    /// Cursor to pass to the next query, when more events may exist.
    pub next_cursor: Option<AuditCursor>,
}

impl AuditPage {
    /// Number of events in this page.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether this page contains no events.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

/// Explicit retention rules for audit events.
///
/// Rules are applied in a fixed order: first events with `timestamp <
/// older_than` are removed, then the oldest events are removed until at most
/// `keep_newest` remain. `older_than` is an exclusive Unix-second boundary;
/// events exactly at the boundary are kept. `keep_newest(0)` removes all
/// matching events. Timestamp ties are broken by event id.
///
/// Retention only runs when an application calls
/// [`crate::AuditSink::apply_retention`] (or the corresponding
/// [`crate::AuditLog`] / [`crate::AuditAdminService`] helper). Recording an
/// event never applies retention. The in-memory sink still applies its
/// capacity eviction on record; that is a separate, lossy bound and is not
/// retention. Counts are derived from the rows observed during the operation;
/// concurrent writers can make the reported counts and final row count differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RetentionPolicy {
    older_than: Option<u64>,
    keep_newest: Option<usize>,
}

impl RetentionPolicy {
    /// Create an empty policy. Applying it removes nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// Remove events strictly older than this Unix second.
    pub fn older_than(mut self, timestamp: u64) -> Self {
        self.older_than = Some(timestamp);
        self
    }

    /// Keep at most this many newest events, removing the oldest beyond it.
    pub fn keep_newest(mut self, count: usize) -> Self {
        self.keep_newest = Some(count);
        self
    }

    /// Exclusive age boundary, when configured.
    pub fn older_than_timestamp(&self) -> Option<u64> {
        self.older_than
    }

    /// Maximum retained event count, when configured.
    pub fn max_events(&self) -> Option<usize> {
        self.keep_newest
    }

    /// Whether the policy has no rules.
    pub fn is_empty(&self) -> bool {
        self.older_than.is_none() && self.keep_newest.is_none()
    }
}

/// Counts returned by an explicit retention run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct RetentionReport {
    /// Total events removed, equal to `removed_by_age + removed_by_count`.
    pub removed: u64,
    /// Events removed by the age rule.
    pub removed_by_age: u64,
    /// Events removed by the count rule after the age rule.
    pub removed_by_count: u64,
    /// Events remaining after applying the policy.
    pub remaining: u64,
}

pub(crate) fn compare_events(left: &AuditEvent, right: &AuditEvent) -> Ordering {
    left.timestamp
        .cmp(&right.timestamp)
        .then_with(|| left.id.cmp(&right.id))
}

pub(crate) fn compare_event_to_cursor(event: &AuditEvent, cursor: &AuditCursor) -> Ordering {
    event
        .timestamp
        .cmp(&cursor.timestamp)
        .then_with(|| event.id.as_str().cmp(cursor.id.as_str()))
}
