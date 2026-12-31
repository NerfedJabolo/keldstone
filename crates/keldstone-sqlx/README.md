# keldstone-sqlx

Official SQLx helpers for Keldstone: a cloneable `Database<DB>` wrapper over an
application-owned `sqlx::Pool`, safe `DbError` conversion into a 500 Problem
Details response, offset and cursor pagination, allowlisted sort/filter query
helpers, an optional SQLx session store, migration status/verify/rollback
helpers, an optional SQLx idempotency store, an opt-in SQLx
statement/slow-statement logging configuration helper, and a PostgreSQL
tenant-transaction helper. Opt-in query spans and pool-readiness helpers add
database observability without automatic query interception.

The integration is deliberately small. Drivers, pool sizing, transactions,
migration files, and query code remain application-owned.

## Cargo features

| Feature | Adds |
| --- | --- |
| `sqlite` / `postgres` / `mysql` | Enable that driver in this crate's SQLx dependency (used by its example, driver tests, and setup helpers). |
| `sessions` | `SqlxSessionStore` and the fixed `keldstone_sessions` table helpers; enables `keldstone/sessions`. |
| `idempotency` | `SqlxIdempotencyStore` and the fixed `keldstone_idempotency` table helpers; enables `keldstone/idempotency`. |
| `migrate` | `run_migrations`, `migration_status`, `verify_migrations`, `rollback_migrations`, and the read-only startup guards `migration_readiness`, `verify_startup`, and `ensure_migrations_up_to_date`. |
| `tenancy` | `begin_tenant_transaction`; implies `postgres` and `keldstone-tenancy`. |
| `telemetry` | `SqlxStatementLogging`, `StatementLogLevel`, `configure_statement_logging`, and `SQLX_QUERY_LOG_TARGET`; adds the optional `log` dependency. |
| `spans` | Explicit `QuerySpan`/`trace_query` SQLx query spans with safe fields, `RowCountClass`, and `SQLX_QUERY_SPAN_TARGET`/`SQLX_QUERY_SPAN_NAME`; adds the optional `tracing` dependency. |
| `readiness` | `PoolSaturation`, `PoolReadinessPolicy`, `PoolReadinessState`, `PoolReadiness`, and `check_pool_readiness`; enables `keldstone/health` and an optional Tokio timer for the saturation grace window. |

There are no default features. The generic `Database<DB>` wrapper works with
whichever SQLx driver your application enables; enable the same driver on your
own SQLx dependency. `SqlxErrorClass` is available with either `spans` or
`readiness`. The list-query sort/filter helpers are unconditional and are not
a Cargo feature.

## Quick start

```rust
use keldstone_sqlx::{Database, DbError};
use sqlx::Postgres;

async fn user_count(db: &Database<Postgres>) -> Result<i64, DbError> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(db.pool())
        .await?;
    Ok(count)
}
```

`Database` implements `Clone`, `Deref<Target = sqlx::Pool<DB>>`, and
`From<Pool<DB>>`; it also exposes `new`, `pool`, `into_pool`, `close`, `begin`,
and `ping`. `DbError` never sends SQL details to clients; use
`as_sqlx`/`into_sqlx` when server-side diagnostics are needed.

## Allowlisted sort and filter queries

`SortPolicy`/`SortParams` (`SortField`, `SortDirection`) and
`FilterPolicy`/`FilterField`/`FilterOperator` parse request input into a
`Sort` or `Filter` that appends SQL fragments to a SQLx `QueryBuilder`. These
helpers are always compiled; they are not behind a Cargo feature. Only columns
named in the policy are emitted, field names and operators are never
interpolated from request input, and every filter value is bound.

`SortParams` implements `keldstone::Input` and exposes the `sort` and `order`
query fields. `sort` accepts comma-separated field names, each optionally
prefixed with `-` (descending) or `+` (ascending); unprefixed fields use
`order` (`asc` by default, or `desc`). `SortPolicy::parse(&params)` — or
`SortPolicy::parse_raw(sort, order)` for raw strings — returns an allowlisted
`Sort`. Unknown fields, invalid directions, more than eight fields, or a sort
string longer than 512 bytes return `QueryError`.

`FilterPolicy::parse` takes decoded query key/value pairs. A key is `field`
for equality or `field[op]` with one of `eq`, `ne`, `gt`, `gte`, `lt`, or
`lte`; each field's allowed operators are fixed in the policy
(`FilterField::new` allows only equality, while `FilterField::with_operators`
declares the set). `FilterField::with_operators` is an associated constructor,
not a chaining method on `FilterField::new`. Unlisted fields, disallowed
operators, malformed keys, more
than 16 filters, or values longer than 4096 bytes return `QueryError`. Values
are stored as `String` and added with `push_bind`, never interpolated; the
helper does not parse numbers, UUIDs, or timestamps, so the mapped column or
parameter type must accept a text parameter (filter text columns or use a
trusted cast/expression in the mapping as appropriate).

```rust
use keldstone_sqlx::{
    FilterField, FilterOperator, FilterPolicy, Pagination, SortField, SortPolicy,
    SortParams,
};
use sqlx::{QueryBuilder, Sqlite};

let sort_policy = SortPolicy::new([
    SortField::new("name", "name"),
    SortField::new("created_at", "created_at"),
]);
let filter_policy = FilterPolicy::new([
    FilterField::new("status", "status"),
    FilterField::with_operators(
        "created_at",
        "created_at",
        &[FilterOperator::Gte, FilterOperator::Lte],
    ),
]);

let sort = sort_policy.parse(&SortParams {
    sort: Some("-created_at,name".to_owned()),
    order: Some("asc".to_owned()),
})?;
let filter = filter_policy.parse([
    ("status", "active"),
    ("created_at[gte]", "2026-01-01"),
])?;

let pagination = Pagination::new(1, 20);
let tenant_id = "tenant-1";
let mut query = QueryBuilder::<Sqlite>::new("SELECT id, name FROM things WHERE tenant_id = ");
query.push_bind(tenant_id);
filter.apply_and(&mut query);
sort.apply(&mut query);
query.push(" LIMIT ").push_bind(i64::from(pagination.limit()));
query.push(" OFFSET ").push_bind(pagination.offset() as i64);
```

Use `Filter::apply` when the builder has no `WHERE` clause and `apply_and` when
it already has a base condition; both, and `Sort::apply`, are no-ops when
nothing was requested. They only append fragments: keep the base query and any
`LIMIT`/`OFFSET` or keyset predicate application-owned. For offset pagination,
bind `Pagination::limit()`/`offset()` as above, apply the same filter to the
`COUNT(*)` and page queries, and construct
`Page::new(rows, pagination, Some(total))`. For cursor pagination, decode
`CursorParams`, apply the same filters and a deterministic sort, fetch
`limit + 1` rows, and build
`CursorPage::from_rows(rows, limit, |row| Cursor::encode(&row.id))`.
`SortField`/`FilterField` column strings are emitted verbatim, so they must be
static, trusted column names or expressions — never request input.

`QueryError` covers parsing only; map it to a 400 Problem Details response in
the handler using `QueryError::message()` (a static, client-safe string).
Database errors from executing the built query remain SQLx errors, which
`DbError` maps to a generic 500.

## Statement logging

The `telemetry` feature configures SQLx's built-in statement and
slow-statement logging without adding query spans or changing query execution:

```toml
keldstone-sqlx = { version = "1.5.0", features = ["telemetry"] }
```

```rust
use std::str::FromStr;
use std::time::Duration;

use keldstone_sqlx::{
    SqlxStatementLogging, StatementLogLevel, configure_statement_logging,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

let logging = SqlxStatementLogging::default()
    .with_statement_level(StatementLogLevel::Debug)
    .with_slow_statement_level(StatementLogLevel::Warn, Duration::from_millis(250));
let options = configure_statement_logging(
    SqliteConnectOptions::from_str("sqlite://app.db")?.create_if_missing(true),
    &logging,
);
let pool = SqlitePoolOptions::new()
    .max_connections(10)
    .connect_with(options)
    .await?;
```

The same helper accepts PostgreSQL and MySQL connection options:

```rust
use sqlx::mysql::{MySqlConnectOptions, MySqlPoolOptions};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

let pg_options = configure_statement_logging(
    PgConnectOptions::from_str(&postgres_url)?,
    &logging,
);
let pg_pool = PgPoolOptions::new().connect_with(pg_options).await?;

let mysql_options = configure_statement_logging(
    MySqlConnectOptions::from_str(&mysql_url)?,
    &logging,
);
let mysql_pool = MySqlPoolOptions::new().connect_with(mysql_options).await?;
```

`SqlxStatementLogging::default()` (also available as `disabled()`) sets both
SQLx levels to `Off`. Apply the helper, including the disabled default, before
creating the pool or connection: SQLx 0.9.1's own connection defaults log
statements at `Debug`, and the helper's explicit `Off` overrides that.
Statement and slow-statement levels are independent; a slow statement is
logged at the slow level rather than the statement level, and a zero slow
threshold treats every statement as slow. The helper accepts any
`sqlx::ConnectOptions`, changes only those connection options, and does not
install a logger, inject spans, or alter query execution.

### Privacy, filters, and retention

SQLx 0.9.1 records the SQL summary and, when different, the full SQL text,
plus rows affected, rows returned, elapsed time, and the slow-query threshold.
Its query log events do not include bound argument values, but that is SQLx
0.9.1's behavior, not a redaction guarantee from this crate. Keep secrets out
of SQL literals, comments, and interpolated SQL, and review log redaction,
access, and retention before enabling statement logs. Do not format SQLx
`ConnectOptions` with `{:?}`: SQLx 0.9.1 driver option types can include
credentials. The helper itself never logs.

SQLx 0.9 emits these events through `tracing` at target `sqlx::query` (also
exported as `keldstone_sqlx::SQLX_QUERY_LOG_TARGET`) and checks the `log` facade.
Your tracing subscriber or `log` logger must enable that target at the
configured level. With `keldstone-telemetry` (which uses `RUST_LOG` when set and
otherwise falls back to `info`):

```sh
RUST_LOG=info,sqlx::query=debug cargo run
RUST_LOG=info,sqlx::query=warn cargo run
```

A filter that suppresses `sqlx::query` still hides these records; configuring
a level in `SqlxStatementLogging` does not change global filtering.

## Query spans

Enable `spans` for explicit, safe-by-default SQLx query spans:

```toml
keldstone-sqlx = { version = "1.5.0", features = ["spans"] }
```

SQLx has no global per-query interception hook, and this crate does not wrap
query builders, rewrite SQL, or install automatic spans. Instrument the call
sites you choose with `QuerySpan` (an RAII guard) or `trace_query` (a future
wrapper):

```rust
use keldstone_sqlx::{QuerySpan, trace_query};

let result = trace_query(
    QuerySpan::for_database::<sqlx::Sqlite>("select_widget", "widgets"),
    sqlx::query_scalar("SELECT name FROM widgets WHERE id = ?1")
        .bind(7_i64)
        .fetch_optional(db.pool()),
    |row| u64::from(row.is_some()),
)
.await?;
```

`QuerySpan::start(operation, target)` creates a guard that records
`duration_ms` when it drops. `QuerySpan::for_database::<DB>(operation, target)`
also records SQLx's `Database::NAME` as `db_system`; `with_db_system` accepts
an explicit static label. Record results with `record_rows(rows)` (which stores
only a `RowCountClass` bucket: `zero`, `one`, `few`, or `many`) and
`mark_ok()` or `record_error(&error)`. Dropping the guard without an outcome
records `cancelled`. `trace_query` instruments the wrapped future and records
the outcome and bucket automatically. The guard itself is not entered, so it
can be held across `.await` points.

Every span uses target `keldstone_sqlx::query` (`SQLX_QUERY_SPAN_TARGET`), span
name `sqlx.query`, and `INFO` level. Its fields are:

| Field | Value |
| --- | --- |
| `operation` | Caller-supplied static low-cardinality label such as `select_user`. |
| `target` | Caller-supplied static low-cardinality label such as `users`. |
| `db_system` | Optional SQLx driver name or caller-supplied static system label. |
| `duration_ms` | Wall-clock duration of the span guard. |
| `row_count_class` | `zero`, `one`, `few`, or `many`; the exact count is not recorded. |
| `error_class` | A `SqlxErrorClass` label such as `database`, `io`, or `row_not_found`. |
| `outcome` | `ok`, `error`, or `cancelled`. |

The helpers have no SQL, parameter, credential, or error-message API, and the
SQLx wrapper passes the caller's future through unchanged. `SqlxErrorClass`
derives only from the shape of a `sqlx::Error`; it never includes the error
message, SQLSTATE, SQL text, bound values, or connection string.

If SQLx statement logging is also enabled on the connection, SQLx's own
`sqlx::query` events can be parented to a `trace_query` span. Those events are
separate from this crate's span fields and, as described under statement
logging, may contain SQL text; the `spans` feature never enables SQLx statement
logging itself. Disable or filter statement logging if SQL text must not be
recorded.

Query spans are opt-in at each call site, but the caller labels are still data.
Use static, low-cardinality values and never put user input, SQL text, emails,
identifiers, or secrets in `operation`, `target`, or `db_system`. This crate
does not install a subscriber or exporter and does not control retention; the
application's tracing filter and exporter decide whether spans are recorded,
where they are sent, and how long they are retained. With `keldstone-telemetry`
or another `EnvFilter`, filter the target explicitly:

```sh
RUST_LOG=info,keldstone_sqlx::query=info cargo run
```

## Pool readiness

Enable `readiness` for driver-generic pool observability helpers:

```rust
use keldstone::Health;
use keldstone_sqlx::{PoolReadinessPolicy, check_pool_readiness};
```

`PoolSaturation::from_pool(&pool)` takes a synchronous snapshot with the current
size, idle count, in-use count, configured maximum, closed flag, utilization
percentage, and a saturation boolean. All values are numeric or boolean and
safe to log. The snapshot is a point-in-time observation, not a reservation.

`check_pool_readiness(&pool, policy).await` returns a `PoolReadiness` with a
`PoolReadinessState`: `Ready` after a successful `SELECT 1` probe, `Saturated`
when utilization is still at or above the policy threshold after a short
10 ms grace window (the probe is skipped so readiness checks do not compete for
connections), `Closed` for a closed pool, or `ProbeFailed` with a safe
`SqlxErrorClass`. The grace window lets a just-dropped connection return to the
idle list before readiness declares saturation; this matters especially for a
`max_connections(1)` SQLite pool, where a completed request can briefly leave
the only connection checked out. A genuinely held connection still reports
`Saturated` after the grace window. The default threshold is 90 percent
(`PoolReadinessPolicy::default()` or
`DEFAULT_SATURATION_THRESHOLD_PERCENT`); `PoolReadinessPolicy::new(percent)`
clamps to `1..=100`. Readiness results contain no SQL text, connection URLs,
credentials, or database error messages.

The helper does not register a `Health` check automatically. Use it from an
async check when needed:

```rust
use std::time::Duration;

use keldstone::Health;
use keldstone_sqlx::{PoolReadinessPolicy, check_pool_readiness};

let pool = db.pool().clone();
let health = Health::new()
    .check_async("database", move || {
        let pool = pool.clone();
        async move {
            check_pool_readiness(&pool, PoolReadinessPolicy::default())
                .await
                .is_ready()
        }
    })
    .with_async_timeout(Duration::from_secs(2));
```

`Health` applies its own timeout to async checks. Direct
`check_pool_readiness` calls are bounded by SQLx's pool acquire timeout and by
any timeout the application wraps around them. The helper does not change pool
configuration, start a background probe, or alter query execution.

## Sessions

Enable `sessions` and create the fixed table in an application migration:

```sql
CREATE TABLE IF NOT EXISTS keldstone_sessions (
  id VARCHAR(255) PRIMARY KEY NOT NULL,
  data TEXT NOT NULL,
  expires_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS keldstone_sessions_expires_at
  ON keldstone_sessions (expires_at);
```

`keldstone_sqlx::CREATE_SESSIONS_TABLE_SQL` carries the table DDL. Then:

```rust
use keldstone::sessions::{Key, Sessions};
use keldstone_sqlx::SqlxSessionStore;

let sessions = Sessions::new(
    SqlxSessionStore::from_pool(pool.clone()),
    Key::from(&[7u8; 64]),
);
```

Saving deletes the old row and inserts the new one in a transaction instead of
using dialect-specific upsert syntax. `load` returns `None` for expired rows;
`purge_expired()` is a manual maintenance call. Session data is stored as JSON
text and is not encrypted by this store. Account/user/token tables are a
different fixed schema: use [`keldstone-auth-sqlx`](../keldstone-auth-sqlx) for
`keldstone-auth-session`, API keys, and lockout stores.

`SqlxSessionStore::with_clock(clock)` controls store-side expiry checks and
cleanup. When you inject a clock into `Sessions::with_clock(clock)`, pass the
same clock to the store so middleware expiry and store expiry agree; otherwise
a manual clock at an older epoch can make the middleware accept a session that
the store immediately treats as expired.

## Idempotency

Enable `idempotency` to back the core `Idempotency` middleware with SQL:

```toml
keldstone-sqlx = { version = "1.5.0", features = ["idempotency"] }
```

Create the fixed `keldstone_idempotency` table in an application migration, or
call `setup_idempotency(&pool).await?` at startup:

```sql
CREATE TABLE IF NOT EXISTS keldstone_idempotency (
  key_hash VARCHAR(64) PRIMARY KEY NOT NULL,
  fingerprint TEXT NOT NULL,
  state VARCHAR(16) NOT NULL,
  response TEXT NOT NULL,
  expires_at BIGINT NOT NULL
);
-- Optional index for cleanup scans (drop IF NOT EXISTS on MySQL):
CREATE INDEX IF NOT EXISTS keldstone_idempotency_expires_at
  ON keldstone_idempotency (expires_at);
```

`keldstone_sqlx::CREATE_IDEMPOTENCY_TABLE_SQL` carries this DDL. MySQL uses
`response LONGTEXT` instead so the default 1 MiB replayable response fits;
`keldstone_sqlx::CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL` carries that variant and
`setup_idempotency` selects it automatically for MySQL. The store itself is
generic over `DB`; enable the driver on your own SQLx dependency as usual.
Driver-specific `setup_idempotency_sqlite`, `setup_idempotency_postgres`, and
`setup_idempotency_mysql` wrappers are available when this crate's matching
feature is enabled.

Wire the store into the core middleware:

```rust
use std::sync::Arc;

use keldstone::{App, Idempotency, IdempotencyConfig};
use keldstone_sqlx::{SqlxIdempotencyStore, setup_idempotency};

setup_idempotency(&pool).await?;
let store = Arc::new(SqlxIdempotencyStore::from_pool(pool.clone()));
let app = App::new(state).layer(
    Idempotency::new(IdempotencyConfig::new()).with_store(store),
);
```

`begin` claims a key with its request fingerprint using a primary-key insert or,
when an existing row has expired, a conditional delete followed by a new insert,
so concurrent claimants cannot both win. The same fingerprint returns
`InProgress` or the stored `Completed` response; a different live fingerprint
returns `Mismatch` (the middleware maps this to 422). `complete` only replaces
the matching unexpired pending row, and `abort` only deletes a matching pending
row. Transitions use short atomic autocommit statements: inserts rely on the
primary key, expired rows are removed and reinserted, and completion is a
conditional update verified by a unique nonce. The store assumes ordinary
read-committed semantics (or MySQL's current-read default) and a shared
database across instances. PostgreSQL REPEATABLE READ or SERIALIZABLE may
surface a serialization failure instead of updating under a concurrent
reclaim; that is returned as a safe store error, not a double claim.

Keys are SHA-256 hashed before storage, so the table has a bounded primary key
and arbitrary key lengths are safe. Fingerprints, timestamps, and responses are
bound parameters. Store errors are static messages and never include keys,
fingerprints, response bytes, or SQL details. The stored response is JSON with
base64-encoded headers and body and is not encrypted; protect the database
accordingly. Expired rows are reclaimed by the next `begin`, and
`purge_expired()` deletes expired rows in bulk. The table name and columns are
fixed, response sizes are bounded by the core `IdempotencyConfig`, and the
store does not retry arbitrary database failures (the middleware maps them to
503). Times are Unix epoch milliseconds and `Duration` TTLs are clamped to at
least one millisecond; `SqlxIdempotencyStore::with_clock(clock)` selects the
clock used for claims, completions, aborts, and cleanup (system time by
default). Pass the same clock to `Idempotency::with_clock(clock)` so middleware
and store expiry windows agree.

## Migrations

Enable `migrate` for application-owned SQLx migrations. The application owns
the migration files, the SQLx pool, and SQLx's default `_sqlx_migrations`
table (`keldstone_sqlx::MIGRATIONS_TABLE`); these helpers do not replace SQLx's
migrator conventions.

### Read-only startup guard

For production startup, use the read-only guard. It never applies migrations
and never creates the migration table:

```rust
use keldstone_sqlx::verify_startup;

let report = verify_startup(&pool, "migrations").await.map_err(|error| {
    // Safe for logs: readiness, counts, versions, and descriptions,
    // but never migration SQL bodies.
    tracing::error!("{error}");
    error
})?;
tracing::info!(?report.counts, "database migrations are ready");
```

`verify_startup` returns a `MigrationStartupReport` only for safe states:
`MigrationReadiness::UpToDate` (all source migrations applied with matching
checksums) and `MigrationReadiness::NoMigrations` (empty source and empty
applied history). It fails closed with
`MigrationStartupError::NotReady(Box<MigrationStartupReport>)` for:

| Readiness | Meaning |
| --- | --- |
| `Pending` | One or more source migrations are not applied. A missing migration table with pending source migrations is also reported as `Pending` (with `table_exists == false`); a fresh database is never mutated to create it. |
| `Dirty` | SQLx recorded a partially applied migration, usually after a failed migration (MySQL can leave this state after non-transactional DDL). Repair the schema and migration row explicitly. |
| `Missing` | An applied migration version is absent from the source directory, including when the source directory is empty but the database has history. |
| `Mismatch` | An applied migration's source checksum differs from the recorded checksum. |
| `DuplicateVersions` | Two or more source files declare the same version and direction. Matching `.up.sql`/`.down.sql` pairs for one version are not duplicates. |

`MigrationStartupReport` exposes `readiness`, `counts` (`applied`, `pending`,
`dirty`, `missing`, `mismatch`, `duplicate_versions`), the duplicate version
list, and a nested `MigrationReport` whose `MigrationStatus` rows use the
existing `MigrationState` semantics. `Display` includes counts, versions, and
migration descriptions for logs but no SQL bodies. `MigrationStartupError`
renders as a generic 503 if it reaches an HTTP handler. Inspection failures
before a readiness decision are `MigrationStartupError::Check`; `readiness()`
and `report()` return `None` for those.

`ensure_migrations_up_to_date` is an alias for `verify_startup` with an
explicit startup name. Despite its name, it does not apply migrations.
`migration_readiness` returns the same `MigrationStartupReport` without
rejecting, which is useful for diagnostics and readiness probes. It still
never mutates schema.

### Explicit apply, status, and rollback

`run_migrations(&pool, "migrations")` is the explicit opt-in schema mutation.
SQLx applies pending migrations in version order, records each version in
`_sqlx_migrations`, and skips versions it has already recorded, so repeated
calls are idempotent. SQLx serializes concurrent migrators with a PostgreSQL
advisory lock or MySQL `GET_LOCK`; SQLite has no separate migration lock and
relies on database locking, so concurrent SQLite runs may fail with busy/locked
errors instead of applying twice. A failed or partially applied migration
blocks later runs until it is repaired. Prefer running migrations as a separate
production step or deploy job; the startup guard never calls this function.

`migration_status` reports applied/pending/dirty/missing/mismatch entries. It
creates `_sqlx_migrations` when missing so a fresh database can report pending
migrations, so it is not read-only; use `migration_readiness` for the
no-mutation check. `verify_migrations` rejects dirty, missing, or
checksum-mismatched history but does not reject pending migrations and may
create the table. `rollback_migrations` refuses versions without a `.down.sql`
file or with a dirty migration.

### Migration guard limits

- The guard inspects SQLx's default `_sqlx_migrations` table only. Applications
  that customize the table name with `Migrator::dangerous_set_table_name` must
  use SQLx's migrator directly.
- Readiness is a point-in-time read. It does not wait for or coordinate with a
  concurrently running migrator, so a startup check during an apply may fail
  closed with a pending or inconsistent snapshot.
- Checksums prove source content matches what SQLx recorded. The guard does not
  inspect the live schema, so it cannot detect out-of-band DDL, missing
  indexes, or a deployment that applied different SQL outside SQLx.
- Duplicate version detection covers the resolved source files. SQLx itself
  does not reject duplicate versions during resolution.
- SQLx's `dirty_version` reports the first dirty version only. The guard still
  fails closed, but `counts.dirty` and `report.dirty` do not enumerate every
  failed row in a manually corrupted migration table.
- Error messages intentionally omit SQL statements and bodies; they include only
  counts, versions, and filename-derived migration descriptions.

## Pagination, cursors, and tenancy

- `Pagination::new(page, per_page)` clamps the page to one-based and the page
  size to `1..=100`; `Page<T>` carries rows, page coordinates, and optional
  total. `Page::total_pages` derives the count when a total is known.
- `Cursor::encode`/`decode`, `CursorParams`, and `CursorPage::from_rows` build
  keyset pagination from a limit-plus-one query. Cursor tokens are base64url
  JSON, not signed or encrypted; validate the decoded keyset values at your
  trust boundary.
- With `tenancy`, `begin_tenant_transaction(&pg_pool, &tenant)` begins a
  PostgreSQL transaction and sets transaction-local `app.tenant_id` with
  `set_config`. The caller owns commit/rollback. Applications must enable and
  write row-level-security policies and use this helper for tenant-scoped
  queries; it does not enforce row scoping by itself.

## Guarantees and limits

- The crate does not select a driver, configure a pool, or wrap query builders.
  It also does not intercept SQLx queries globally for spans. Use SQLx directly
  with `Database::pool()` or `Deref`, and instrument chosen call sites with the
  opt-in `spans` helpers.
- Transactions and connection lifetime are application-owned. SQL details stay
  server-side; `DbError` responses are a generic 500.
- The session table name and columns are fixed. Missing indexes or migrations
  surface as database errors, not automatic schema repair.
- The idempotency table name and columns are fixed as well. Keys are hashed, so
  raw keys are not available for debugging; stored responses may contain
  sensitive data and are not encrypted by this crate. Missing tables surface as
  store errors rather than automatic schema repair.
- Statement logging is opt-in through `telemetry` and applies only to
  connections built from the configured options. It passes SQLx's SQL text and
  row counts through without redaction; it does not sanitize SQL literals or
  comments, and applications must keep secrets out of SQL text.
- Query spans are opt-in through `spans` and cover only call sites that
  explicitly use `QuerySpan` or `trace_query`. They never record SQL text,
  bound parameters, credentials, or error messages, and bucket row counts.
  Caller labels must be static, low-cardinality, and free of secrets; the
  application's tracing subscriber/exporter controls retention.
- Pool readiness is opt-in through `readiness`. Its probe runs `SELECT 1` when
  the pool is open and below the saturation threshold, waits a brief grace
  window before treating a saturated snapshot as final, and skips the probe
  when still saturated. It returns only counts, states, and safe error classes,
  and does not register a health check by itself. A saturated single-connection
  pool can still return `Saturated` while another operation holds the
  connection; treat that as expected workload, not necessarily a failed probe.
- Sort and filter helpers append fragments to an application-owned
  `QueryBuilder`. They only emit columns declared in the policy and bind
  filter values as text (`String`); they do not parse value types or generate
  keyset predicates. Column strings are static, trusted mappings and must never
  come from request input.
- SQLx is the canonical migration layer. SeaORM applications can use
  `keldstone-seaorm` over the same SQLx pool while keeping SQLx migrations.
- No query caching, read/write splitting, sharding, retries, or automatic
  transaction retry is provided.

## Documentation

- [SQLx integration](../../docs/integrations.md#sqlx),
  [allowlisted sorting and filtering](../../docs/integrations.md#allowlisted-sorting-and-filtering),
  and
  [sessions](../../docs/integrations.md#sessions).
- [Cookbook SQLx and database workflow](../../docs/cookbook.md).
- [Batteries and feature reference](../../docs/batteries.md), the
  "Database migrations and SeaORM" section of the integrations guide, and
  [limitations and non-goals](../../docs/limitations.md).
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-auth-sqlx`](../keldstone-auth-sqlx) — fixed-schema auth stores.
- [`keldstone-seaorm`](../keldstone-seaorm) — SeaORM over an application SQLx pool.
- [`keldstone-tenancy`](../keldstone-tenancy) — tenant extraction, not row scoping.
- [`keldstone-jobs`](../keldstone-jobs) — jobs schema helpers and transactional
  outbox enqueueing.
- [`keldstone`](../keldstone) — sessions middleware and `DbError` responses.
