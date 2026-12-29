# keldstone-audit

Safe, append-only audit events with a bounded in-memory sink and an optional
fixed-schema SQLx sink. Keldstone 1.0 adds filtered keyset-paginated queries,
explicit retention policies, bounded JSON Lines/CSV export, and an admin
service with audit-of-purge/export events. The 1.0 event shapes, `AuditSink::record`,
memory sink, and SQLx sink remain compatible; query and retention are additive
methods with default implementations that return a safe unsupported error for
custom 1.0 sinks.

Application code supplies identifiers and actions. Auth integrations never
include passwords, tokens, cookies, headers, or request bodies; the event model
has no field for them. Never put secrets in `metadata`.

## Cargo features

There are no default features.

| Feature | Adds |
| --- | --- |
| `sqlx` | Generic `SqlxAuditSink`, `setup_audit`, `setup_audit_indexes`, and the public DDL/index constants. |
| `sqlite` | SQLite driver support, `setup_audit_sqlite`/`setup_audit_indexes_sqlite`, and SQLite tests. |
| `postgres` | PostgreSQL driver support, `setup_audit_postgres`/`setup_audit_indexes_postgres`, and env-gated tests. |
| `mysql` | MySQL driver support (including RSA auth), `setup_audit_mysql`/`setup_audit_indexes_mysql`, and env-gated tests. |

The memory sink, query types, retention, export encoding, and admin service
work without a feature. Enable the SQLx driver features used by the
application's own SQLx dependency.

## Quick start

```rust
use keldstone_audit::{
    AuditActor, AuditEvent, AuditLog, AuditOutcome, AuditQuery, MemoryAuditSink,
};

let log = AuditLog::new(MemoryAuditSink::new(1_024));
log.record(
    AuditEvent::new(
        AuditActor::User("user-1".into()),
        "auth.login",
        AuditOutcome::Success,
    )
    .with_target("account-1")
    .with_request_id("req-1")
    .with_metadata("method", "password"),
)
.await;

let page = log
    .query(AuditQuery::new().with_action("auth.login").with_limit(50))
    .await?;
for event in &page.events {
    // event.id, event.timestamp, event.actor, event.action, event.target,
    // event.outcome, event.request_id, event.metadata
}
```

`AuditLog::record` ignores append failures at the event boundary, as in 1.0.
Use `AuditSink::record` directly if the caller must observe storage errors.

## Querying and pagination

`AuditQuery` supports exact filters for actor kind, actor id, action, target,
outcome, and request id, plus an inclusive Unix-second time range. Ordering is
deterministic by `(timestamp, id)`, newest first by default; use
`AuditOrder::OldestFirst` for the reverse. Page sizes default to
`DEFAULT_PAGE_SIZE` (100) and are clamped to `MAX_PAGE_SIZE` (1,000).

```rust
use keldstone_audit::{AuditActorKind, AuditOrder, AuditQuery};

let query = AuditQuery::new()
    .with_actor_kind(AuditActorKind::User)
    .with_action("auth.login")
    .with_from_timestamp(1_700_000_000)
    .with_to_timestamp(1_700_086_400)
    .with_order(AuditOrder::NewestFirst)
    .with_limit(200);

let first = log.query(query.clone()).await?;
if let Some(cursor) = first.next_cursor.clone() {
    let second = log.query(query.with_cursor(cursor)).await?;
}
```

Cursors are keyset positions, not access tokens. A cursor must be used with the
ordering it was issued for; a mismatch returns a safe validation error. Treat
cursors from HTTP requests as untrusted input, and keep authorization checks on
the query endpoint. Listings return only stored event columns; there is no
body field and metadata is returned as stored.

## Retention

Retention is explicit. It only runs through `AuditSink::apply_retention`,
`AuditLog::apply_retention`, or `AuditAdminService::apply_retention`; recording
an event never applies retention. Memory capacity eviction on `record` remains
separate and lossy.

`RetentionPolicy` combines an exclusive age boundary (`timestamp < older_than`)
with a count bound (`keep_newest`). Rules run in this order:

1. remove events strictly older than `older_than`;
2. remove the oldest events until at most `keep_newest` remain.

Timestamp ties are broken by event id. `keep_newest(0)` removes all remaining
events. `older_than` exactly at an event timestamp keeps that event. An empty
policy removes nothing.

```rust
use keldstone_audit::RetentionPolicy;

let now = 1_700_086_400_u64;
let policy = RetentionPolicy::new()
    .older_than(now.saturating_sub(90 * 24 * 60 * 60))
    .keep_newest(1_000_000);
let report = log.apply_retention(policy).await?;
// report.removed, report.removed_by_age, report.removed_by_count,
// report.remaining
```

Both the memory and SQLx sinks return removal and remaining counts. Age-based
and count-based rules are two steps, not one transaction across unrelated
operations; concurrent appends can change the final count by the number of
concurrent appends, and counts are derived from the rows observed during the
operation. Schedule retention as a controlled maintenance operation.

## Export

`AuditLog::export` and the free `export_audit` function stream bounded pages to
any `std::io::Write` as JSON Lines or CSV. Exports require a sink that supports
`query`.

```rust
use keldstone_audit::{AuditExportOptions, AuditQuery};

let mut output = Vec::new();
let summary = log
    .export(
        AuditQuery::new(),
        AuditExportOptions::jsonl().with_max_events(10_000),
        &mut output,
    )
    .await?;
// summary.events, summary.bytes
```

JSON Lines: one compact serialized `AuditEvent` per line, using the event's
Serde schema: `id`, `timestamp`, `actor` (`{"kind": ..., "id": ...}` for
identified actors), `action`, `target`, `outcome`, `request_id`, and `metadata`
(a JSON object of string values).

CSV: header `id,timestamp,actor_kind,actor_id,action,target,outcome,request_id,metadata`
followed by one row per event. Fields containing a comma, quote, CR, or LF are
quoted and internal quotes are doubled; embedded newlines stay inside the
quoted field. Missing target/request/actor ids are empty fields. Metadata is a
compact JSON object in the final CSV field. `AUDIT_CSV_HEADER` is the header
constant.

Exports are bounded to `MAX_EXPORT_EVENTS` (100,000) events and can be lowered
with `AuditExportOptions::with_max_events`. They read bounded pages using
cursors and write incrementally. If the matching set exceeds the budget, the
export returns a safe error; because output is incremental, a failed export may
leave partial output, and callers must discard it on error.

CSV export is machine-oriented. It intentionally leaves values beginning with
spreadsheet formula characters (`=`, `+`, `-`, `@`) unchanged, because
rewriting them would alter stored audit data. Do not open untrusted exports
directly in a spreadsheet; import or inspect them as raw text.

## SQLx setup and additive migrations

The SQLx sink uses the fixed `keldstone_audit_events` table. The 1.0 schema is
unchanged and no schema-version change is required. `CREATE_AUDIT_TABLE_SQL`:

```sql
CREATE TABLE IF NOT EXISTS keldstone_audit_events (
  id VARCHAR(64) PRIMARY KEY NOT NULL,
  timestamp BIGINT NOT NULL,
  actor_kind VARCHAR(32) NOT NULL,
  actor_id VARCHAR(128),
  action VARCHAR(128) NOT NULL,
  target VARCHAR(255),
  outcome VARCHAR(16) NOT NULL,
  request_id VARCHAR(128),
  metadata TEXT NOT NULL
);
```

Queries and retention benefit from these additive indexes:

```sql
CREATE INDEX IF NOT EXISTS keldstone_audit_events_timestamp_idx
  ON keldstone_audit_events (timestamp, id);
CREATE INDEX IF NOT EXISTS keldstone_audit_events_actor_idx
  ON keldstone_audit_events (actor_kind, actor_id, timestamp);
CREATE INDEX IF NOT EXISTS keldstone_audit_events_action_idx
  ON keldstone_audit_events (action, timestamp);
CREATE INDEX IF NOT EXISTS keldstone_audit_events_request_idx
  ON keldstone_audit_events (request_id);
```

Existing 1.0 deployments can keep their table and add indexes by rerunning
`setup_audit`/`setup_audit_sqlite`/`setup_audit_postgres`/`setup_audit_mysql`
or by calling the dedicated `setup_audit_indexes` helper. SQLite and
PostgreSQL use `CREATE INDEX IF NOT EXISTS`. MySQL has no
`CREATE INDEX IF NOT EXISTS`, so `CREATE_AUDIT_INDEXES_MYSQL_SQL` omits it and
the helper treats MySQL duplicate-index error 1061 as success. The public
`CREATE_AUDIT_INDEXES_SQL` and `CREATE_AUDIT_INDEXES_MYSQL_SQL` constants carry
the statements for application-owned migrations.

```rust
use std::sync::Arc;

use keldstone_audit::{AuditLog, SqlxAuditSink, setup_audit};

setup_audit(&pool).await?;
let log = AuditLog::new(SqlxAuditSink::new(pool.clone()));
```

The SQLx sink is generic over `DB`; enable the driver on both the application's
SQLx dependency and this crate's matching feature. Driver-specific setup
wrappers exist for convenience. The MySQL `metadata` column is `TEXT`, so one
event's metadata must fit the MySQL `TEXT` limit (64 KiB); the fixed schema is
not migrated automatically. Errors from the sink are static safe messages and
never include SQL details, parameter values, or metadata.

## Admin service and route integration

`AuditAdminService` is a service API, not an HTTP router. This crate deliberately
does not depend on `keldstone-auth-session` or `keldstone-orgs`: those crates
optionally depend on `keldstone-audit`, so depending back on them would create a
package dependency cycle. Applications own the admin route and its access
checks.

```rust
use keldstone_audit::{AuditAdminService, AuditQuery};

// Route responsibilities shown conceptually; auth types come from the app.
// 1. require CurrentUser (or an equivalent authenticated principal)
// 2. require an audit-admin role or organization permission
// 3. reject/scope cross-tenant access (see limitations: events have no org field)
let page = admin.list(AuditQuery::new().with_limit(100)).await?;
```

The service records `audit.retention.apply` for retention and `audit.export`
for exports, including policy/count or format/count metadata. The export event
is appended after the export finishes, so it is not part of the export just
written. Recording follows `AuditLog::record` semantics and does not fail the
operation if that append fails. `list` is a read and is not auto-audited; add
access logging if required.

Route integration checklist:

- Authenticate the caller, then authorize an audit-admin role or organization
  permission on every list, export, and retention route.
- Enforce tenant/organization scoping before building the query. Audit events
  have no organization column; use separate sinks/tables or an
  application-defined target convention consistently.
- Parse and validate query parameters, cursors, formats, limits, and retention
  rules. Page and export limits are enforced by this crate, but authorization
  and business validation are application responsibilities.
- Set appropriate response headers: `Content-Type: application/json` for pages,
  `application/x-ndjson` for JSON Lines, `text/csv` for CSV, `Content-Disposition`
  for downloads, and no-store caching for audit data.
- Rate-limit and monitor read/export/retention endpoints. Exporting audit data
  is sensitive; protect the destination and transport.
- Do not map safe `AuditError` messages into raw database errors, and do not
  expose one tenant's audit data to another.

## Security, compliance, and limits

- Events store identifiers, actions, targets, request ids, outcomes, and
  application-supplied metadata. There is no request body, header, cookie, or
  password field. Never place secrets or raw credentials in metadata.
- Query, export, and retention access must be restricted to trusted
  administrators. Export files deliberately contain audit data, including
  metadata; store and transmit them as sensitive data.
- The crate does not encrypt events at rest, sign them, or provide a hash chain,
  WORM storage, or tamper evidence. Anyone with database access can modify rows.
  Append-only is a usage convention here, not an enforced database property.
- Retention is irreversible. The crate does not implement legal holds,
  litigation holds, backup policy, or compliance schedules. A legal hold must
  prevent calling retention (or must use a separate store). Test retention
  policies before production use and keep database backups as required.
- Safe error messages are static strings. SQLx filters, cursors, limits, and
  retention boundaries are bound parameters over fixed SQL and the fixed table.
- Limits: default page 100, maximum page 1,000, maximum export 100,000 events.
  Individual event metadata can still be large (up to the database column
  limit), so bound event size in the application.
- CSV formula injection is not mitigated by design for machine exports; see the
  export section.

## Limitations

- Events have no organization/tenant column. Tenant-scoped audit history needs
  separate sinks/tables or consistent application-side filtering.
- No admin HTTP router, UI, authentication, or authorization is included. Use
  `AuditAdminService` behind application routes.
- The in-memory sink is bounded and lossy on record; it is intended for tests
  and single-process use. Use SQLx for durable audit history.
- The SQL table/columns are fixed and are not migrated automatically. Indexes
  are additive and accepted by 1.0 tables. MySQL metadata is limited to `TEXT`.
- MySQL string comparisons use the column collation; if the table was created
  with a case-insensitive collation, exact-match filters and id ordering can be
  case-insensitive there. Use case-stable identifiers or migrate to a binary
  collation if that matters. SQLite, PostgreSQL, and the memory sink compare
  text case-sensitively by default.
- Retention runs only when called; there is no background scheduler. Age and
  count rules are separate steps and are not a transaction with concurrent
  append activity.
- Queries use exact matches and keyset cursors; they do not provide totals,
  arbitrary metadata predicates, or full-text search.
- No tamper-evident log, signing, encryption at rest, or legal-hold engine is
  provided. The application and database operator own those controls.

## Tests

```sh
cargo test -p keldstone-audit
cargo test -p keldstone-audit --features sqlite
cargo clippy -p keldstone-audit --all-targets --features sqlite -- -D warnings
```

PostgreSQL and MySQL tests compile with their features and skip unless a URL is
provided:

```sh
KELDSTONE_TEST_POSTGRES_URL=postgres://... cargo test -p keldstone-audit \
  --features postgres --test drivers
KELDSTONE_TEST_MYSQL_URL=mysql://... cargo test -p keldstone-audit \
  --features mysql --test drivers
```

SQLite coverage includes record/query filters, cursor pagination, ordering,
retention age/count boundaries, setup idempotency, and field round-trips.
Memory tests cover the same query/retention paths plus export escaping, bounded
page/export limits, custom 1.0 sink defaults, and admin audit-of-operation
events.
