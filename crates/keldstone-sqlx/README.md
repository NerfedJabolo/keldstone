# keldstone-sqlx

Official SQLx helpers for Keldstone: a cloneable `Database<DB>` wrapper over an
application-owned `sqlx::Pool`, safe `DbError` conversion into a 500 Problem
Details response, offset and cursor pagination, an optional SQLx session store,
migration status/verify/rollback helpers, an optional SQLx idempotency store,
an opt-in SQLx statement/slow-statement logging configuration helper, and a
PostgreSQL tenant-transaction helper.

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

There are no default features. The generic `Database<DB>` wrapper works with
whichever SQLx driver your application enables; enable the same driver on your
own SQLx dependency.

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

## Statement logging

The `telemetry` feature configures SQLx's built-in statement and
slow-statement logging without adding query spans or changing query execution:

```toml
keldstone-sqlx = { version = "1.0.0", features = ["telemetry"] }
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

## Idempotency

Enable `idempotency` to back the core `Idempotency` middleware with SQL:

```toml
keldstone-sqlx = { version = "1.0.0", features = ["idempotency"] }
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
least one millisecond; like the core stores, time comes from the system wall
clock.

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
  Use SQLx directly with `Database::pool()` or `Deref`.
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
- SQLx is the canonical migration layer. SeaORM applications can use
  `keldstone-seaorm` over the same SQLx pool while keeping SQLx migrations.
- No query caching, read/write splitting, sharding, retries, or automatic
  transaction retry is provided.

## Documentation

- [SQLx integration](../../docs/integrations.md#sqlx) and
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
