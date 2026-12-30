//! Append-only audit events with safe, bounded event shapes plus optional
//! query, retention, and export support.
//!
//! # Core API
//!
//! [`AuditEvent`] stores identifiers, an action, an optional target or request
//! id, an outcome, and application-supplied metadata. The event shape has no
//! field for request bodies, headers, cookies, passwords, or tokens; never put
//! secrets in `metadata`. [`AuditSink`] is the persistence boundary,
//! [`AuditLog`] is a convenience wrapper that ignores append failures at an
//! event boundary, and [`MemoryAuditSink`] keeps a bounded in-memory window.
//! The `sqlx` feature adds the fixed-schema SQLx sink and setup helpers.
//!
//! # Query, pagination, and retention
//!
//! [`AuditSink::query`] and [`AuditSink::apply_retention`] are additive methods
//! with default implementations that return a safe unsupported error, so
//! existing 1.0 sinks keep compiling unchanged. The memory and SQLx sinks
//! implement both. Queries support exact actor-kind, actor-id, action, target,
//! outcome, and request-id filters plus an inclusive timestamp range. Results
//! use keyset cursors and a deterministic `(timestamp, id)` order, newest or
//! oldest first. Page sizes default to [`DEFAULT_PAGE_SIZE`] and are clamped
//! to [`MAX_PAGE_SIZE`]. Cursors are positions, not authorization tokens.
//!
//! [`RetentionPolicy`] combines an exclusive age boundary with a count bound.
//! Retention only runs through an explicit `apply_retention` call; recording
//! never silently applies it. The age rule runs first, then the oldest events
//! are removed until at most the count remains. [`RetentionReport`] returns
//! removal and remaining counts. The in-memory sink's capacity eviction on
//! record is separate and remains lossy.
//!
//! # Export
//!
//! [`export_audit`] streams bounded pages to a writer as JSON Lines or CSV.
//! JSON Lines writes the Serde schema of [`AuditEvent`]. CSV writes a fixed
//! header and escapes commas, quotes, CR, and LF; metadata is compact JSON in
//! one field. Exports are limited to [`MAX_EXPORT_EVENTS`] events. The export
//! only reads stored event fields and never adds request bodies or secrets.
//! CSV export intentionally leaves formula-like values unchanged for
//! machine consumption; do not open untrusted exports directly in a
//! spreadsheet.
//!
//! # SQL schema and additive migrations
//!
//! The SQLx sink uses the fixed table [`AUDIT_TABLE`]. Existing 1.0 tables
//! remain valid; no column or schema-version change is required. The base DDL
//! is [`CREATE_AUDIT_TABLE_SQL`]:
//!
//! ```sql
//! CREATE TABLE IF NOT EXISTS keldstone_audit_events (
//!   id VARCHAR(64) PRIMARY KEY NOT NULL,
//!   timestamp BIGINT NOT NULL,
//!   actor_kind VARCHAR(32) NOT NULL,
//!   actor_id VARCHAR(128),
//!   action VARCHAR(128) NOT NULL,
//!   target VARCHAR(255),
//!   outcome VARCHAR(16) NOT NULL,
//!   request_id VARCHAR(128),
//!   metadata TEXT NOT NULL
//! );
//! ```
//!
//! [`CREATE_AUDIT_INDEXES_SQL`] and [`CREATE_AUDIT_INDEXES_MYSQL_SQL`] contain
//! additive query/retention indexes. `setup_audit` creates the table and tries
//! those indexes; `setup_audit_indexes` adds only the indexes to an existing
//! table. MySQL lacks `CREATE INDEX IF NOT EXISTS`, so the helper tolerates a
//! duplicate-index error for an already-present index.
//!
//! # Admin routes and access control
//!
//! [`AuditAdminService`] is a service API, not an HTTP router. This crate
//! intentionally does not depend on the auth or organization crates because
//! those crates optionally depend on `keldstone-audit`; depending back on them
//! would create a package cycle. Applications own the route: authenticate the
//! caller (for example with `CurrentUser`), authorize an audit-admin role or
//! organization permission, apply tenant scoping, then call
//! [`AuditAdminService::list`], [`AuditAdminService::export`], or
//! [`AuditAdminService::apply_retention`]. Export and retention operations
//! record `audit.export` and `audit.retention.apply` events.
//!
//! # Security, compliance, and limits
//!
//! Audit data is sensitive. List and export access must be restricted to
//! trusted administrators, exports must be stored and transmitted securely,
//! and retention is irreversible. The sink is append-only by convention, not
//! tamper-evident: it has no hash chain, signature, or write-once enforcement,
//! and anyone with database access can alter rows. Applications remain
//! responsible for legal holds, backup/restore, encryption at rest, retention
//! schedules, and compliance policy. A legal hold should prevent calling
//! retention (or should target a separate store); this crate does not implement
//! holds. Query and retention use bound parameters and fixed SQL, and errors
//! are static messages that do not expose SQL details.
//!
//! # Features
//!
//! No features are enabled by default. `sqlx` adds the generic SQLx sink and
//! setup helpers; `sqlite`, `postgres`, and `mysql` enable the corresponding
//! SQLx driver, setup wrappers, and driver tests. The memory sink, queries,
//! retention policies, export encoding, and admin service need no feature.
//!
//! # Limitations
//!
//! Events have no organization/tenant column, so organization-scoped queries
//! must partition sinks or filter application-defined fields. The schema is
//! fixed and not migrated automatically. The MySQL `metadata` column is
//! `TEXT` (64 KiB), so oversized metadata fails at record time. MySQL string
//! comparisons use the column collation, so a case-insensitive collation can
//! make exact-match filters and id ordering case-insensitive; SQLite,
//! PostgreSQL, and the memory sink compare text case-sensitively by default.
//! Memory events are lost on process exit. Retention is a caller-invoked
//! maintenance operation; there is no scheduler or background purge.

use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::query::{compare_event_to_cursor, compare_events};

/// Audit operation failure with a safe message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditError {
    message: String,
}

impl AuditError {
    /// Create a safe audit error message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for AuditError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for AuditError {}

/// Result alias for audit operations.
pub type AuditResult<T> = Result<T, AuditError>;

/// Boxed audit-sink future.
pub type AuditFuture<'a, T> = Pin<Box<dyn Future<Output = AuditResult<T>> + Send + 'a>>;

/// The actor category stored with an audit event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditActorKind {
    /// A signed-in user id.
    User,
    /// An API key id.
    ApiKey,
    /// A verified external subject.
    Subject,
    /// A framework or application system action.
    System,
    /// An unauthenticated or not-yet-identified action.
    Anonymous,
}

impl AuditActorKind {
    /// Stable snake-case representation stored in SQL and cursors.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::ApiKey => "api_key",
            Self::Subject => "subject",
            Self::System => "system",
            Self::Anonymous => "anonymous",
        }
    }
}

impl fmt::Display for AuditActorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for AuditActorKind {
    type Err = AuditError;

    fn from_str(value: &str) -> AuditResult<Self> {
        match value {
            "user" => Ok(Self::User),
            "api_key" => Ok(Self::ApiKey),
            "subject" => Ok(Self::Subject),
            "system" => Ok(Self::System),
            "anonymous" => Ok(Self::Anonymous),
            _ => Err(AuditError::new("invalid audit actor kind")),
        }
    }
}

/// The actor associated with an audit event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum AuditActor {
    /// A signed-in user id.
    User(String),
    /// An API key id.
    ApiKey(String),
    /// A verified external subject.
    Subject(String),
    /// A framework or application system action.
    System,
    /// An unauthenticated or not-yet-identified action.
    Anonymous,
}

impl AuditActor {
    /// Actor category.
    pub fn kind(&self) -> AuditActorKind {
        match self {
            Self::User(_) => AuditActorKind::User,
            Self::ApiKey(_) => AuditActorKind::ApiKey,
            Self::Subject(_) => AuditActorKind::Subject,
            Self::System => AuditActorKind::System,
            Self::Anonymous => AuditActorKind::Anonymous,
        }
    }

    /// Actor identifier for identified actors; `System` and `Anonymous` have
    /// no id.
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::User(id) | Self::ApiKey(id) | Self::Subject(id) => Some(id),
            Self::System | Self::Anonymous => None,
        }
    }
}

/// Audit outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    /// The action succeeded.
    Success,
    /// The action was denied by policy or credentials.
    Denied,
    /// The action failed unexpectedly.
    Failure,
}

impl AuditOutcome {
    /// Stable snake-case representation stored in SQL.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Denied => "denied",
            Self::Failure => "failure",
        }
    }
}

impl fmt::Display for AuditOutcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for AuditOutcome {
    type Err = AuditError;

    fn from_str(value: &str) -> AuditResult<Self> {
        match value {
            "success" => Ok(Self::Success),
            "denied" => Ok(Self::Denied),
            "failure" => Ok(Self::Failure),
            _ => Err(AuditError::new("invalid audit outcome")),
        }
    }
}

/// One append-only audit event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    /// Stable event id.
    pub id: String,
    /// Creation time as Unix seconds.
    pub timestamp: u64,
    /// Actor responsible for the action.
    pub actor: AuditActor,
    /// Stable dotted action name.
    pub action: String,
    /// Optional target identifier.
    pub target: Option<String>,
    /// Outcome.
    pub outcome: AuditOutcome,
    /// Resolved request id, when available.
    pub request_id: Option<String>,
    /// Optional application-supplied metadata. Never include secrets, tokens,
    /// cookies, headers, or request bodies.
    pub metadata: BTreeMap<String, String>,
}

impl AuditEvent {
    /// Create an event with a generated id and current timestamp.
    pub fn new(actor: AuditActor, action: impl Into<String>, outcome: AuditOutcome) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: unix_now(),
            actor,
            action: action.into(),
            target: None,
            outcome,
            request_id: None,
            metadata: BTreeMap::new(),
        }
    }

    /// Set a target identifier.
    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    /// Set the request id.
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }

    /// Add one string metadata field. Use only non-secret identifiers.
    pub fn with_metadata(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.metadata.insert(key.into(), value.into());
        self
    }
}

/// Audit event persistence.
pub trait AuditSink: Send + Sync + 'static {
    /// Persist one event.
    fn record<'a>(&'a self, event: AuditEvent) -> AuditFuture<'a, ()>;

    /// Return one filtered, paginated page of events.
    ///
    /// The default keeps custom 1.0 sinks source-compatible and reports a safe
    /// unsupported error. The memory and SQLx sinks implement this method.
    fn query<'a>(&'a self, _query: AuditQuery) -> AuditFuture<'a, AuditPage> {
        Box::pin(async { Err(AuditError::new("audit sink does not support queries")) })
    }

    /// Apply an explicit retention policy and return removal counts.
    ///
    /// The default keeps custom 1.0 sinks source-compatible and reports a safe
    /// unsupported error. Recording an event never applies retention.
    fn apply_retention<'a>(&'a self, _policy: RetentionPolicy) -> AuditFuture<'a, RetentionReport> {
        Box::pin(async { Err(AuditError::new("audit sink does not support retention")) })
    }
}

/// Bounded in-memory audit sink for tests and single-process applications.
#[derive(Clone)]
pub struct MemoryAuditSink {
    events: Arc<Mutex<VecDeque<AuditEvent>>>,
    capacity: usize,
}

impl Default for MemoryAuditSink {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl MemoryAuditSink {
    /// Create a bounded memory sink. Capacity is clamped to `1..=65_536`.
    pub fn new(capacity: usize) -> Self {
        Self {
            events: Arc::new(Mutex::new(VecDeque::new())),
            capacity: capacity.clamp(1, 65_536),
        }
    }

    /// Return a snapshot in oldest-to-newest order.
    pub fn snapshot(&self) -> Vec<AuditEvent> {
        self.events
            .lock()
            .map(|events| events.iter().cloned().collect())
            .unwrap_or_default()
    }
}

impl AuditSink for MemoryAuditSink {
    fn record<'a>(&'a self, event: AuditEvent) -> AuditFuture<'a, ()> {
        Box::pin(async move {
            let Ok(mut events) = self.events.lock() else {
                return Err(AuditError::new("audit sink unavailable"));
            };
            events.push_back(event);
            while events.len() > self.capacity {
                events.pop_front();
            }
            Ok(())
        })
    }

    fn query<'a>(&'a self, query: AuditQuery) -> AuditFuture<'a, AuditPage> {
        Box::pin(async move {
            query.validate()?;
            let order = query.order();
            let limit = query.limit();
            let Ok(events) = self.events.lock() else {
                return Err(AuditError::new("audit sink unavailable"));
            };
            let mut matching: Vec<AuditEvent> = events
                .iter()
                .filter(|event| event_matches(event, &query))
                .cloned()
                .collect();
            drop(events);
            matching.sort_by(|left, right| match order {
                AuditOrder::NewestFirst => compare_events(right, left),
                AuditOrder::OldestFirst => compare_events(left, right),
            });
            let next_cursor = if matching.len() > limit {
                let cursor = matching
                    .get(limit - 1)
                    .map(|event| AuditCursor::new(event.timestamp, event.id.clone(), order));
                matching.truncate(limit);
                cursor
            } else {
                None
            };
            Ok(AuditPage {
                events: matching,
                next_cursor,
            })
        })
    }

    fn apply_retention<'a>(&'a self, policy: RetentionPolicy) -> AuditFuture<'a, RetentionReport> {
        Box::pin(async move {
            let Ok(mut events) = self.events.lock() else {
                return Err(AuditError::new("audit sink unavailable"));
            };
            let mut removed_by_age = 0_u64;
            let mut removed_by_count = 0_u64;
            if let Some(older_than) = policy.older_than_timestamp() {
                let before = events.len();
                events.retain(|event| event.timestamp >= older_than);
                removed_by_age = (before - events.len()) as u64;
            }
            if let Some(keep_newest) = policy.max_events()
                && events.len() > keep_newest
            {
                let remove_count = events.len() - keep_newest;
                let mut order: Vec<usize> = (0..events.len()).collect();
                order.sort_by(|&left, &right| compare_events(&events[left], &events[right]));
                let mut remove = vec![false; events.len()];
                for index in order.into_iter().take(remove_count) {
                    remove[index] = true;
                }
                let before = events.len();
                let mut index = 0;
                events.retain(|_| {
                    let should_remove = remove[index];
                    index += 1;
                    !should_remove
                });
                removed_by_count = (before - events.len()) as u64;
            }
            Ok(RetentionReport {
                removed: removed_by_age + removed_by_count,
                removed_by_age,
                removed_by_count,
                remaining: events.len() as u64,
            })
        })
    }
}

fn event_matches(event: &AuditEvent, query: &AuditQuery) -> bool {
    if query
        .actor_kind()
        .is_some_and(|kind| event.actor.kind() != kind)
    {
        return false;
    }
    if query
        .actor_id()
        .is_some_and(|id| event.actor.id() != Some(id))
    {
        return false;
    }
    if query.action().is_some_and(|action| event.action != action) {
        return false;
    }
    if query
        .target()
        .is_some_and(|target| event.target.as_deref() != Some(target))
    {
        return false;
    }
    if query
        .outcome()
        .is_some_and(|outcome| event.outcome != outcome)
    {
        return false;
    }
    if query
        .request_id()
        .is_some_and(|request_id| event.request_id.as_deref() != Some(request_id))
    {
        return false;
    }
    if query
        .from_timestamp()
        .is_some_and(|from| event.timestamp < from)
    {
        return false;
    }
    if query.to_timestamp().is_some_and(|to| event.timestamp > to) {
        return false;
    }
    if let Some(cursor) = query.cursor() {
        let ordering = compare_event_to_cursor(event, cursor);
        let matches = match query.order() {
            AuditOrder::NewestFirst => ordering == Ordering::Less,
            AuditOrder::OldestFirst => ordering == Ordering::Greater,
        };
        if !matches {
            return false;
        }
    }
    true
}

/// Convenience service wrapper around an audit sink.
#[derive(Clone)]
pub struct AuditLog {
    sink: Arc<dyn AuditSink>,
}

impl AuditLog {
    /// Create a log backed by any audit sink.
    pub fn new(sink: impl AuditSink) -> Self {
        Self {
            sink: Arc::new(sink),
        }
    }

    /// Create a log from an already shared sink.
    pub fn from_shared(sink: Arc<dyn AuditSink>) -> Self {
        Self { sink }
    }

    /// Record one event, ignoring storage failures at the event boundary.
    pub async fn record(&self, event: AuditEvent) {
        let _ = self.sink.record(event).await;
    }

    /// Record a convenience event.
    pub async fn event(&self, actor: AuditActor, action: &str, outcome: AuditOutcome) {
        self.record(AuditEvent::new(actor, action, outcome)).await;
    }

    /// Return one filtered, paginated page of events.
    ///
    /// Sinks that do not implement queries return a safe unsupported error.
    pub async fn query(&self, query: AuditQuery) -> AuditResult<AuditPage> {
        self.sink.query(query).await
    }

    /// Apply an explicit retention policy.
    ///
    /// Sinks that do not implement retention return a safe unsupported error.
    pub async fn apply_retention(&self, policy: RetentionPolicy) -> AuditResult<RetentionReport> {
        self.sink.apply_retention(policy).await
    }

    /// Export matching events as bounded JSON Lines or CSV.
    ///
    /// See [`export_audit`] for format, size-limit, and partial-output
    /// semantics.
    pub async fn export<W: std::io::Write>(
        &self,
        query: AuditQuery,
        options: AuditExportOptions,
        writer: &mut W,
    ) -> AuditResult<AuditExportSummary> {
        export_audit(self.sink.as_ref(), query, options, writer).await
    }
}

/// Fixed SQL table name used by the SQLx audit sink.
pub const AUDIT_TABLE: &str = "keldstone_audit_events";

/// Portable base table DDL for the SQLx audit sink.
///
/// The MySQL `metadata` column is `TEXT`, so one event's metadata must fit the
/// MySQL `TEXT` limit (64 KiB). The schema is fixed and is not migrated
/// automatically.
pub const CREATE_AUDIT_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS keldstone_audit_events (\
id VARCHAR(64) PRIMARY KEY NOT NULL, \
timestamp BIGINT NOT NULL, \
actor_kind VARCHAR(32) NOT NULL, \
actor_id VARCHAR(128), \
action VARCHAR(128) NOT NULL, \
target VARCHAR(255), \
outcome VARCHAR(16) NOT NULL, \
request_id VARCHAR(128), \
metadata TEXT NOT NULL)";

const AUDIT_TIMESTAMP_INDEX_SQL: &str = "CREATE INDEX IF NOT EXISTS \
     keldstone_audit_events_timestamp_idx ON keldstone_audit_events (timestamp, id)";
const AUDIT_ACTOR_INDEX_SQL: &str = "CREATE INDEX IF NOT EXISTS \
     keldstone_audit_events_actor_idx ON keldstone_audit_events (actor_kind, actor_id, timestamp)";
const AUDIT_ACTION_INDEX_SQL: &str = "CREATE INDEX IF NOT EXISTS \
     keldstone_audit_events_action_idx ON keldstone_audit_events (action, timestamp)";
const AUDIT_REQUEST_INDEX_SQL: &str = "CREATE INDEX IF NOT EXISTS \
     keldstone_audit_events_request_idx ON keldstone_audit_events (request_id)";

/// Additive query/retention index statements for SQLite and PostgreSQL.
pub const CREATE_AUDIT_INDEXES_SQL: &[&str] = &[
    AUDIT_TIMESTAMP_INDEX_SQL,
    AUDIT_ACTOR_INDEX_SQL,
    AUDIT_ACTION_INDEX_SQL,
    AUDIT_REQUEST_INDEX_SQL,
];

/// Fixed audit table and index DDL for SQLite and PostgreSQL.
pub const AUDIT_SCHEMA_SQL: &[&str] = &[
    CREATE_AUDIT_TABLE_SQL,
    AUDIT_TIMESTAMP_INDEX_SQL,
    AUDIT_ACTOR_INDEX_SQL,
    AUDIT_ACTION_INDEX_SQL,
    AUDIT_REQUEST_INDEX_SQL,
];

const AUDIT_TIMESTAMP_INDEX_MYSQL_SQL: &str = "CREATE INDEX \
     keldstone_audit_events_timestamp_idx ON keldstone_audit_events (timestamp, id)";
const AUDIT_ACTOR_INDEX_MYSQL_SQL: &str = "CREATE INDEX \
     keldstone_audit_events_actor_idx ON keldstone_audit_events (actor_kind, actor_id, timestamp)";
const AUDIT_ACTION_INDEX_MYSQL_SQL: &str = "CREATE INDEX \
     keldstone_audit_events_action_idx ON keldstone_audit_events (action, timestamp)";
const AUDIT_REQUEST_INDEX_MYSQL_SQL: &str = "CREATE INDEX \
     keldstone_audit_events_request_idx ON keldstone_audit_events (request_id)";

/// Additive query/retention index statements for MySQL.
///
/// MySQL does not support `CREATE INDEX IF NOT EXISTS`; the setup helper
/// ignores the duplicate-index error when an index already exists.
pub const CREATE_AUDIT_INDEXES_MYSQL_SQL: &[&str] = &[
    AUDIT_TIMESTAMP_INDEX_MYSQL_SQL,
    AUDIT_ACTOR_INDEX_MYSQL_SQL,
    AUDIT_ACTION_INDEX_MYSQL_SQL,
    AUDIT_REQUEST_INDEX_MYSQL_SQL,
];

/// Fixed audit table and index DDL for MySQL.
///
/// The same statements as [`AUDIT_SCHEMA_SQL`], except MySQL index statements
/// cannot use `IF NOT EXISTS`.
pub const AUDIT_SCHEMA_MYSQL_SQL: &[&str] = &[
    CREATE_AUDIT_TABLE_SQL,
    AUDIT_TIMESTAMP_INDEX_MYSQL_SQL,
    AUDIT_ACTOR_INDEX_MYSQL_SQL,
    AUDIT_ACTION_INDEX_MYSQL_SQL,
    AUDIT_REQUEST_INDEX_MYSQL_SQL,
];

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(feature = "sqlx")]
fn sql_for_database<DB: sqlx::Database>(sql: &str) -> String {
    if DB::NAME != "PostgreSQL" {
        return sql.to_owned();
    }
    let mut output = String::with_capacity(sql.len() + 16);
    let mut parameter = 1_usize;
    for character in sql.chars() {
        if character == '?' {
            output.push('$');
            output.push_str(&parameter.to_string());
            parameter += 1;
        } else {
            output.push(character);
        }
    }
    output
}

mod admin;
mod export;
mod query;
#[cfg(feature = "sqlx")]
mod sqlx_sink;
pub use admin::AuditAdminService;
pub use export::{
    AUDIT_CSV_HEADER, AuditExportFormat, AuditExportOptions, AuditExportSummary, MAX_EXPORT_EVENTS,
    export_audit,
};
pub use query::{
    AuditCursor, AuditOrder, AuditPage, AuditQuery, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE,
    RetentionPolicy, RetentionReport,
};
#[cfg(feature = "sqlx")]
pub use sqlx_sink::{SqlxAuditSink, setup_audit, setup_audit_indexes};
#[cfg(all(feature = "sqlx", feature = "mysql"))]
pub use sqlx_sink::{setup_audit_indexes_mysql, setup_audit_mysql};
#[cfg(all(feature = "sqlx", feature = "postgres"))]
pub use sqlx_sink::{setup_audit_indexes_postgres, setup_audit_postgres};
#[cfg(all(feature = "sqlx", feature = "sqlite"))]
pub use sqlx_sink::{setup_audit_indexes_sqlite, setup_audit_sqlite};

#[cfg(test)]
mod tests {
    use super::*;

    fn make_event(
        id: &str,
        timestamp: u64,
        actor: AuditActor,
        action: &str,
        outcome: AuditOutcome,
    ) -> AuditEvent {
        let mut event = AuditEvent::new(actor, action, outcome);
        event.id = id.to_owned();
        event.timestamp = timestamp;
        event
    }

    fn page_ids(page: AuditPage) -> Vec<String> {
        page.events.into_iter().map(|event| event.id).collect()
    }

    #[tokio::test]
    async fn memory_sink_is_bounded_and_append_only() {
        let sink = MemoryAuditSink::new(2);
        let first = AuditEvent::new(
            AuditActor::User("u1".into()),
            "auth.login",
            AuditOutcome::Success,
        );
        let second = AuditEvent::new(
            AuditActor::ApiKey("k1".into()),
            "api_key.revoke",
            AuditOutcome::Success,
        );
        let third = AuditEvent::new(AuditActor::Anonymous, "auth.login", AuditOutcome::Denied);
        sink.record(first).await.unwrap();
        sink.record(second).await.unwrap();
        sink.record(third).await.unwrap();
        let events = sink.snapshot();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].action, "api_key.revoke");
        assert_eq!(events[1].outcome, AuditOutcome::Denied);
        let encoded = serde_json::to_string(&events[0]).unwrap();
        assert!(!encoded.contains("secret"));
    }

    #[tokio::test]
    async fn memory_query_filters_and_orders() {
        let sink = MemoryAuditSink::new(32);
        let events = vec![
            make_event(
                "e1",
                100,
                AuditActor::User("u1".into()),
                "auth.login",
                AuditOutcome::Success,
            )
            .with_target("acct-1")
            .with_request_id("r1"),
            make_event(
                "e2",
                200,
                AuditActor::User("u1".into()),
                "auth.logout",
                AuditOutcome::Success,
            )
            .with_target("acct-1")
            .with_request_id("r2"),
            make_event(
                "e3",
                300,
                AuditActor::ApiKey("k1".into()),
                "api_key.revoke",
                AuditOutcome::Success,
            )
            .with_target("acct-2")
            .with_request_id("r3"),
            make_event(
                "e4",
                400,
                AuditActor::Anonymous,
                "auth.login",
                AuditOutcome::Denied,
            )
            .with_request_id("r4"),
            make_event(
                "e5",
                500,
                AuditActor::User("u2".into()),
                "user.update",
                AuditOutcome::Failure,
            )
            .with_target("acct-1")
            .with_request_id("r1"),
        ];
        for event in events {
            sink.record(event).await.unwrap();
        }

        assert_eq!(
            page_ids(sink.query(AuditQuery::new()).await.unwrap()),
            vec!["e5", "e4", "e3", "e2", "e1"]
        );
        assert_eq!(
            page_ids(
                sink.query(
                    AuditQuery::new()
                        .with_order(AuditOrder::OldestFirst)
                        .with_limit(2)
                )
                .await
                .unwrap()
            ),
            vec!["e1", "e2"]
        );
        assert_eq!(
            page_ids(
                sink.query(AuditQuery::new().with_actor_kind(AuditActorKind::User))
                    .await
                    .unwrap()
            ),
            vec!["e5", "e2", "e1"]
        );
        assert_eq!(
            page_ids(
                sink.query(AuditQuery::new().with_actor_id("u1"))
                    .await
                    .unwrap()
            ),
            vec!["e2", "e1"]
        );
        assert_eq!(
            page_ids(
                sink.query(AuditQuery::new().with_action("auth.login"))
                    .await
                    .unwrap()
            ),
            vec!["e4", "e1"]
        );
        assert_eq!(
            page_ids(
                sink.query(AuditQuery::new().with_target("acct-1"))
                    .await
                    .unwrap()
            ),
            vec!["e5", "e2", "e1"]
        );
        assert_eq!(
            page_ids(
                sink.query(AuditQuery::new().with_outcome(AuditOutcome::Denied))
                    .await
                    .unwrap()
            ),
            vec!["e4"]
        );
        assert_eq!(
            page_ids(
                sink.query(AuditQuery::new().with_request_id("r1"))
                    .await
                    .unwrap()
            ),
            vec!["e5", "e1"]
        );
        assert_eq!(
            page_ids(
                sink.query(
                    AuditQuery::new()
                        .with_from_timestamp(200)
                        .with_to_timestamp(400)
                )
                .await
                .unwrap()
            ),
            vec!["e4", "e3", "e2"]
        );
    }

    #[tokio::test]
    async fn memory_query_paginates_with_cursors() {
        let sink = MemoryAuditSink::new(8);
        for (id, timestamp) in [
            ("e1", 100),
            ("e2", 200),
            ("e3", 300),
            ("e4", 400),
            ("e5", 500),
        ] {
            sink.record(make_event(
                id,
                timestamp,
                AuditActor::System,
                "system.task",
                AuditOutcome::Success,
            ))
            .await
            .unwrap();
        }

        let first = sink.query(AuditQuery::new().with_limit(2)).await.unwrap();
        assert_eq!(page_ids(first.clone()), vec!["e5", "e4"]);
        let second = sink
            .query(
                AuditQuery::new()
                    .with_limit(2)
                    .with_cursor(first.next_cursor.clone().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(page_ids(second.clone()), vec!["e3", "e2"]);
        let third = sink
            .query(
                AuditQuery::new()
                    .with_limit(2)
                    .with_cursor(second.next_cursor.clone().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(page_ids(third.clone()), vec!["e1"]);
        assert!(third.next_cursor.is_none());

        let mut query = AuditQuery::new()
            .with_order(AuditOrder::OldestFirst)
            .with_limit(1);
        let mut seen = Vec::new();
        loop {
            let page = sink.query(query.clone()).await.unwrap();
            seen.extend(page.events.iter().map(|event| event.id.clone()));
            match page.next_cursor {
                Some(cursor) => query = query.with_cursor(cursor),
                None => break,
            }
        }
        assert_eq!(seen, vec!["e1", "e2", "e3", "e4", "e5"]);

        let mismatch = sink
            .query(
                AuditQuery::new()
                    .with_order(AuditOrder::OldestFirst)
                    .with_cursor(first.next_cursor.unwrap()),
            )
            .await;
        assert_eq!(
            mismatch.unwrap_err(),
            AuditError::new("audit cursor does not match query order")
        );

        let invalid_range = sink
            .query(
                AuditQuery::new()
                    .with_from_timestamp(500)
                    .with_to_timestamp(100),
            )
            .await;
        assert_eq!(
            invalid_range.unwrap_err(),
            AuditError::new("audit query time range is invalid")
        );
    }

    #[tokio::test]
    async fn memory_query_clamps_page_size() {
        let sink = MemoryAuditSink::new(MAX_PAGE_SIZE + 1);
        for index in 0..=(MAX_PAGE_SIZE as u64) {
            sink.record(make_event(
                &format!("e{index:04}"),
                index,
                AuditActor::System,
                "system.task",
                AuditOutcome::Success,
            ))
            .await
            .unwrap();
        }
        assert_eq!(AuditQuery::new().with_limit(0).limit(), 1);
        assert_eq!(
            AuditQuery::new().with_limit(usize::MAX).limit(),
            MAX_PAGE_SIZE
        );
        let page = sink
            .query(AuditQuery::new().with_limit(usize::MAX))
            .await
            .unwrap();
        assert_eq!(page.events.len(), MAX_PAGE_SIZE);
        assert!(page.next_cursor.is_some());
    }

    #[tokio::test]
    async fn query_orders_timestamp_ties_by_event_id() {
        let sink = MemoryAuditSink::new(4);
        for id in ["a", "b", "c"] {
            sink.record(make_event(
                id,
                100,
                AuditActor::System,
                "system.task",
                AuditOutcome::Success,
            ))
            .await
            .unwrap();
        }
        assert_eq!(
            page_ids(sink.query(AuditQuery::new()).await.unwrap()),
            vec!["c", "b", "a"]
        );
        let first = sink
            .query(
                AuditQuery::new()
                    .with_order(AuditOrder::OldestFirst)
                    .with_limit(1),
            )
            .await
            .unwrap();
        assert_eq!(page_ids(first.clone()), vec!["a"]);
        let second = sink
            .query(
                AuditQuery::new()
                    .with_order(AuditOrder::OldestFirst)
                    .with_limit(1)
                    .with_cursor(first.next_cursor.unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(page_ids(second), vec!["b"]);
    }

    #[tokio::test]
    async fn memory_retention_applies_age_then_count_boundaries() {
        let sink = MemoryAuditSink::new(8);
        for (id, timestamp) in [("e1", 100), ("e2", 200), ("e3", 300), ("e4", 300)] {
            sink.record(make_event(
                id,
                timestamp,
                AuditActor::System,
                "system.task",
                AuditOutcome::Success,
            ))
            .await
            .unwrap();
        }

        let report = sink
            .apply_retention(RetentionPolicy::new().older_than(200).keep_newest(2))
            .await
            .unwrap();
        assert_eq!(report.removed_by_age, 1);
        assert_eq!(report.removed_by_count, 1);
        assert_eq!(report.removed, 2);
        assert_eq!(report.remaining, 2);
        let remaining: Vec<String> = sink.snapshot().into_iter().map(|event| event.id).collect();
        assert_eq!(remaining, vec!["e3", "e4"]);

        let report = sink
            .apply_retention(RetentionPolicy::new().keep_newest(1))
            .await
            .unwrap();
        assert_eq!(report.removed_by_count, 1);
        assert_eq!(report.remaining, 1);
        assert_eq!(sink.snapshot()[0].id, "e4");

        let report = sink
            .apply_retention(RetentionPolicy::new().older_than(300))
            .await
            .unwrap();
        assert_eq!(report.removed, 0);
        assert_eq!(report.remaining, 1);

        let report = sink.apply_retention(RetentionPolicy::new()).await.unwrap();
        assert_eq!(report.removed, 0);
        assert_eq!(report.remaining, 1);

        let report = sink
            .apply_retention(RetentionPolicy::new().keep_newest(0))
            .await
            .unwrap();
        assert_eq!(report.removed, 1);
        assert_eq!(report.remaining, 0);
        assert!(sink.snapshot().is_empty());
    }

    struct RecordOnly;

    impl AuditSink for RecordOnly {
        fn record<'a>(&'a self, _event: AuditEvent) -> AuditFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn custom_sinks_keep_the_query_and_retention_defaults() {
        let sink = RecordOnly;
        sink.record(make_event(
            "e1",
            100,
            AuditActor::System,
            "system.task",
            AuditOutcome::Success,
        ))
        .await
        .unwrap();
        assert_eq!(
            sink.query(AuditQuery::new()).await.unwrap_err(),
            AuditError::new("audit sink does not support queries")
        );
        assert_eq!(
            sink.apply_retention(RetentionPolicy::new().older_than(1))
                .await
                .unwrap_err(),
            AuditError::new("audit sink does not support retention")
        );
    }

    #[tokio::test]
    async fn export_jsonl_and_csv_escape_fields_and_stream_pages() {
        let sink = MemoryAuditSink::new(8);
        let first = make_event(
            "e1",
            100,
            AuditActor::User("u,1".into()),
            "auth,login",
            AuditOutcome::Success,
        )
        .with_target("acct \"one\"")
        .with_request_id("req\n1")
        .with_metadata("note", "line1\nline2")
        .with_metadata("quote", "say \"hi\"");
        let second = make_event(
            "e2",
            200,
            AuditActor::System,
            "system.task",
            AuditOutcome::Failure,
        );
        sink.record(second.clone()).await.unwrap();
        sink.record(first.clone()).await.unwrap();

        let mut csv = Vec::new();
        let summary = export_audit(
            &sink,
            AuditQuery::new().with_order(AuditOrder::OldestFirst),
            AuditExportOptions::csv(),
            &mut csv,
        )
        .await
        .unwrap();
        let csv = String::from_utf8(csv).unwrap();
        assert_eq!(summary.events, 2);
        assert_eq!(summary.bytes, csv.len() as u64);
        assert!(csv.starts_with(&format!("{AUDIT_CSV_HEADER}\n")));
        assert!(csv.contains("\"u,1\""));
        assert!(csv.contains("\"auth,login\""));
        assert!(csv.contains("\"acct \"\"one\"\"\""));
        assert!(csv.contains("\"req\n1\""));
        let metadata = serde_json::to_string(&first.metadata).unwrap();
        let escaped_metadata = format!("\"{}\"", metadata.replace('"', "\"\""));
        assert!(csv.contains(&escaped_metadata));

        let mut jsonl = Vec::new();
        let summary = export_audit(
            &sink,
            AuditQuery::new().with_limit(1),
            AuditExportOptions::jsonl(),
            &mut jsonl,
        )
        .await
        .unwrap();
        let jsonl = String::from_utf8(jsonl).unwrap();
        let lines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(lines.len(), 2);
        let parsed: Vec<AuditEvent> = lines
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(parsed, vec![second, first]);
        assert_eq!(summary.events, 2);
        assert_eq!(summary.bytes, jsonl.len() as u64);
    }

    #[tokio::test]
    async fn export_enforces_bounded_event_limits() {
        let sink = MemoryAuditSink::new(8);
        for (id, timestamp) in [("e1", 100), ("e2", 200), ("e3", 300)] {
            sink.record(make_event(
                id,
                timestamp,
                AuditActor::System,
                "system.task",
                AuditOutcome::Success,
            ))
            .await
            .unwrap();
        }

        let mut output = Vec::new();
        let error = export_audit(
            &sink,
            AuditQuery::new().with_limit(1),
            AuditExportOptions::jsonl().with_max_events(2),
            &mut output,
        )
        .await
        .unwrap_err();
        assert_eq!(
            error,
            AuditError::new("audit export exceeds the maximum event count")
        );
        assert_eq!(String::from_utf8(output).unwrap().lines().count(), 2);

        let mut output = Vec::new();
        let summary = export_audit(
            &sink,
            AuditQuery::new().with_limit(1),
            AuditExportOptions::jsonl().with_max_events(3),
            &mut output,
        )
        .await
        .unwrap();
        assert_eq!(summary.events, 3);
    }

    #[tokio::test]
    async fn admin_service_audits_retention_and_export() {
        let sink = MemoryAuditSink::new(32);
        let admin = AuditAdminService::new(AuditLog::new(sink.clone()));
        for (id, timestamp) in [("e1", 100), ("e2", 200), ("e3", 300)] {
            sink.record(make_event(
                id,
                timestamp,
                AuditActor::System,
                "system.task",
                AuditOutcome::Success,
            ))
            .await
            .unwrap();
        }
        assert_eq!(
            admin
                .list(AuditQuery::new().with_limit(10))
                .await
                .unwrap()
                .events
                .len(),
            3
        );

        let report = admin
            .apply_retention(
                AuditActor::User("admin".into()),
                RetentionPolicy::new().keep_newest(1),
            )
            .await
            .unwrap();
        assert_eq!(report.removed, 2);
        let snapshot = sink.snapshot();
        assert_eq!(snapshot.len(), 2);
        let retention_event = snapshot.last().unwrap();
        assert_eq!(retention_event.action, "audit.retention.apply");
        assert_eq!(retention_event.actor, AuditActor::User("admin".into()));
        assert_eq!(retention_event.outcome, AuditOutcome::Success);
        assert_eq!(
            retention_event.metadata.get("removed").map(String::as_str),
            Some("2")
        );
        assert_eq!(
            retention_event
                .metadata
                .get("keep_newest")
                .map(String::as_str),
            Some("1")
        );

        let mut output = Vec::new();
        let summary = admin
            .export(
                AuditActor::User("admin".into()),
                AuditQuery::new().with_order(AuditOrder::OldestFirst),
                AuditExportOptions::jsonl(),
                &mut output,
            )
            .await
            .unwrap();
        assert_eq!(summary.events, 2);
        let output = String::from_utf8(output).unwrap();
        assert!(!output.contains("\"action\":\"audit.export\""));
        let snapshot = sink.snapshot();
        let export_event = snapshot.last().unwrap();
        assert_eq!(export_event.action, "audit.export");
        assert_eq!(
            export_event.metadata.get("format").map(String::as_str),
            Some("jsonl")
        );
        assert_eq!(
            export_event.metadata.get("events").map(String::as_str),
            Some("2")
        );
    }

    #[derive(Clone, Default)]
    struct RecordingSink {
        events: Arc<Mutex<Vec<AuditEvent>>>,
    }

    impl AuditSink for RecordingSink {
        fn record<'a>(&'a self, event: AuditEvent) -> AuditFuture<'a, ()> {
            Box::pin(async move {
                let Ok(mut events) = self.events.lock() else {
                    return Err(AuditError::new("audit sink unavailable"));
                };
                events.push(event);
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn admin_service_records_a_failed_retention() {
        let sink = RecordingSink::default();
        let admin = AuditAdminService::new(AuditLog::new(sink.clone()));
        let error = admin
            .apply_retention(AuditActor::System, RetentionPolicy::new().older_than(1))
            .await
            .unwrap_err();
        assert_eq!(
            error,
            AuditError::new("audit sink does not support retention")
        );
        let events = sink.events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "audit.retention.apply");
        assert_eq!(events[0].outcome, AuditOutcome::Failure);
        assert_eq!(
            events[0].metadata.get("older_than").map(String::as_str),
            Some("1")
        );
    }
}
