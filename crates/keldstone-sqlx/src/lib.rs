//! Official SQLx integration helpers.
//!
//! The integration is intentionally small: it wraps an application-owned
//! [`sqlx::Pool`] in a cloneable [`Database`] value with pool access,
//! connection, transaction, and ping helpers, and maps SQLx errors to a safe
//! 500 Problem Details response. Database drivers and migrations remain owned
//! by the application. Optional features add fixed-schema session and
//! idempotency stores, migration reporting and startup readiness guards,
//! pagination/cursor helpers, PostgreSQL tenant helpers, and opt-in SQLx
//! statement/slow-statement logging configuration, explicit query spans, and
//! pool-readiness helpers.
//!
//! # Statement and slow-statement logging
//!
//! Enable `telemetry` for an opt-in, safe-by-default helper that maps a small
//! Keldstone configuration onto SQLx's per-connection `log_statements` and
//! `log_slow_statements` settings. `SqlxStatementLogging::default()` disables
//! both levels, `configure_statement_logging` applies the settings, and
//! `SQLX_QUERY_LOG_TARGET` carries SQLx's `sqlx::query` log target for filter
//! construction. The helper does not install a logger, inject spans, or change
//! query execution. Statement logs can include SQL text and row counts; keep
//! secrets out of SQL literals and review log redaction, access, and retention.
//! See the module documentation for filter guidance and driver examples.
//!
//! # Query spans
//!
//! Enable `spans` for explicit, safe-by-default SQLx query spans. SQLx does not
//! provide a global per-query interception hook, so this crate does not
//! install automatic spans or wrap query builders. Application code opts in at
//! each call site with `QuerySpan` (an RAII guard) or `trace_query` (a future
//! wrapper). Spans record caller-supplied low-cardinality `operation` and
//! `target` labels, the optional SQLx driver name, `duration_ms`, a
//! `row_count_class` bucket, a safe `error_class`, and an `outcome`. They never
//! accept SQL text, bound parameter values, connection options, or error
//! messages. Spans use target `keldstone_sqlx::query` at `INFO`; the
//! application's subscriber and exporter control filtering and retention. Use
//! static labels that contain no secrets, user input, or identifiers. If SQLx
//! statement logging is separately enabled, SQLx's own events (which may
//! contain SQL text) can be parented to a `trace_query` span; the `spans`
//! feature never enables statement logging.
//!
//! # Pool readiness
//!
//! Enable `readiness` for `PoolSaturation::from_pool` and
//! `check_pool_readiness`. The helpers are driver-generic and safe to log:
//! they return pool counts, a saturation state, and a classified
//! `SqlxErrorClass` on probe failure, never SQL text, connection URLs,
//! credentials, or database error messages. Before reporting saturation,
//! `check_pool_readiness` waits a brief grace window for recently returned
//! connections to become idle; if utilization is still at or above the
//! configured threshold it skips its `SELECT 1` probe.
//! The crate does not register a `Health` check automatically; use
//! `keldstone::Health::check_async` with the helper as shown in the readiness
//! module documentation, or pass the boolean result to your own readiness
//! mechanism.
//!
//! # Migrations and startup readiness
//!
//! Enable `migrate` for migration helpers. The application owns the migration
//! files, the SQLx pool, and the `_sqlx_migrations` table. `run_migrations` is
//! an explicit opt-in schema mutation: never call it from the read-only startup
//! guard path. SQLx records each applied version and skips versions it has
//! already recorded, so calling it more than once is idempotent. Concurrent
//! runs are serialized by SQLx's PostgreSQL advisory lock or MySQL `GET_LOCK`;
//! SQLite relies on database locking and can return busy/locked errors instead
//! of applying twice.
//!
//! For production startup, use the read-only guard:
//!
//! ```ignore
//! use keldstone_sqlx::verify_startup;
//!
//! let report = verify_startup(&pool, "migrations").await?;
//! tracing::info!(?report.counts, "database migrations are ready");
//! ```
//!
//! `verify_startup` (and its alias `ensure_migrations_up_to_date`) never
//! creates the migration table and never applies migrations. It returns a
//! `MigrationStartupReport` only for safe states (`MigrationReadiness::UpToDate`
//! or `MigrationReadiness::NoMigrations`) and returns a
//! `MigrationStartupError::NotReady` error for pending, dirty, missing,
//! checksum-mismatched, or duplicate-version migration state. The error and
//! report carry counts, versions, and migration descriptions for logs but no
//! migration SQL bodies. `migration_readiness` returns the same report
//! without rejecting, which is useful for diagnostics and readiness probes.
//!
//! The guard inspects SQLx's default `_sqlx_migrations` table. Applications that
//! customize the table name with `Migrator::dangerous_set_table_name` must use
//! SQLx's migrator directly. Readiness is a point-in-time read and does not
//! coordinate with a concurrently running migrator; it checks recorded
//! versions and checksums, not live schema shape or out-of-band DDL changes.
//!
//! # Idempotency store
//!
//! Enable `idempotency` to back `keldstone::Idempotency` with the fixed
//! `keldstone_idempotency` table. Create the table with `setup_idempotency(&pool)`
//! or an application migration (SQLite/PostgreSQL DDL shown; MySQL uses the
//! variant exposed as `CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL` and selected by the
//! setup helper):
//!
//! ```sql
//! CREATE TABLE IF NOT EXISTS keldstone_idempotency (
//!   key_hash VARCHAR(64) PRIMARY KEY NOT NULL,
//!   fingerprint TEXT NOT NULL,
//!   state VARCHAR(16) NOT NULL,
//!   response TEXT NOT NULL,
//!   expires_at BIGINT NOT NULL
//! );
//! ```
//!
//! ```ignore
//! use std::sync::Arc;
//!
//! use keldstone::{App, Idempotency, IdempotencyConfig};
//! use keldstone_sqlx::{SqlxIdempotencyStore, setup_idempotency};
//!
//! setup_idempotency(&pool).await?;
//! let store = Arc::new(SqlxIdempotencyStore::from_pool(pool.clone()));
//! let app = App::new(state).layer(
//!     Idempotency::new(IdempotencyConfig::new()).with_store(store),
//! );
//! ```
//!
//! `begin` claims a key with a primary-key insert or an expired-row delete and
//! reinsert, so concurrent claimants cannot both win. The same fingerprint
//! returns `InProgress` or `Completed`; a different live fingerprint returns
//! `Mismatch`. `complete` and `abort` only act on the matching unexpired pending
//! row. Transitions use short atomic autocommit statements: inserts rely on the
//! primary key, expired rows are removed and reinserted, and completion is a
//! conditional update verified by a unique nonce. The store assumes ordinary
//! read-committed semantics (or MySQL's current-read default) and a shared
//! database across instances. PostgreSQL REPEATABLE READ/SERIALIZABLE may
//! surface serialization failures instead of updating under a race; those are
//! returned as safe store errors.
//!
//! Keys are SHA-256 hashed before storage. Fingerprints, timestamps, and
//! serialized responses are bound parameters. Stored responses contain the
//! status, headers, and base64 body and are not encrypted. Store errors are
//! static and omit keys, fingerprints, response bytes, and SQL details. Expired
//! rows are reclaimed by `begin`; `SqlxIdempotencyStore::purge_expired` deletes
//! them in bulk. Pass the same clock to
//! `SqlxIdempotencyStore::with_clock(clock)` and
//! `Idempotency::with_clock(clock)` so middleware and store expiry agree. The
//! table schema is fixed and not repaired automatically.

use std::fmt;
use std::ops::Deref;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
#[cfg(feature = "migrate")]
use std::path::Path;

#[cfg(feature = "migrate")]
mod migrations;
#[cfg(feature = "migrate")]
pub use migrations::{
    MIGRATIONS_TABLE, MigrationCounts, MigrationReadiness, MigrationReport, MigrationStartupError,
    MigrationStartupReport, MigrationState, MigrationStatus, ensure_migrations_up_to_date,
    migration_readiness, migration_status, rollback_migrations, verify_migrations, verify_startup,
};
mod query;
pub use query::{
    Filter, FilterField, FilterOperator, FilterPolicy, QueryError, Sort, SortDirection, SortField,
    SortParams, SortPolicy,
};
#[cfg(feature = "tenancy")]
mod tenancy;
#[cfg(feature = "tenancy")]
pub use tenancy::begin_tenant_transaction;
#[cfg(feature = "telemetry")]
mod telemetry;
#[cfg(feature = "telemetry")]
pub use telemetry::{
    SQLX_QUERY_LOG_TARGET, SqlxStatementLogging, StatementLogLevel, configure_statement_logging,
};
#[cfg(any(feature = "spans", feature = "readiness"))]
mod error_class;
#[cfg(any(feature = "spans", feature = "readiness"))]
pub use error_class::SqlxErrorClass;
#[cfg(feature = "readiness")]
mod readiness;
#[cfg(feature = "readiness")]
pub use readiness::{
    DEFAULT_SATURATION_THRESHOLD_PERCENT, PoolReadiness, PoolReadinessPolicy, PoolReadinessState,
    PoolSaturation, check_pool_readiness,
};
#[cfg(feature = "spans")]
mod spans;
#[cfg(feature = "spans")]
pub use spans::{
    QueryOutcome, QuerySpan, RowCountClass, SQLX_QUERY_SPAN_NAME, SQLX_QUERY_SPAN_TARGET,
    trace_query,
};
#[cfg(feature = "idempotency")]
mod idempotency;
#[cfg(all(feature = "idempotency", feature = "mysql"))]
pub use idempotency::setup_idempotency_mysql;
#[cfg(all(feature = "idempotency", feature = "postgres"))]
pub use idempotency::setup_idempotency_postgres;
#[cfg(all(feature = "idempotency", feature = "sqlite"))]
pub use idempotency::setup_idempotency_sqlite;
#[cfg(feature = "idempotency")]
pub use idempotency::{
    CREATE_IDEMPOTENCY_TABLE_MYSQL_SQL, CREATE_IDEMPOTENCY_TABLE_SQL, IDEMPOTENCY_SCHEMA_MYSQL_SQL,
    IDEMPOTENCY_SCHEMA_SQL, IDEMPOTENCY_TABLE, SqlxIdempotencyStore, setup_idempotency,
};

use keldstone::{IntoResponse, ProblemDetails, Response};
use sqlx::{Database as SqlxDatabase, Pool, Transaction};

#[cfg(feature = "sessions")]
mod sessions;
#[cfg(feature = "sessions")]
pub use sessions::{
    CREATE_SESSIONS_TABLE_SQL, SESSIONS_SCHEMA_SQL, SESSIONS_TABLE, SqlxSessionStore,
};

/// Safe offset/limit pagination for query helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pagination {
    page: u32,
    per_page: u32,
}

impl Pagination {
    /// Create pagination with a clamped page (`>= 1`) and per-page size (`1..=100`).
    pub fn new(page: u32, per_page: u32) -> Self {
        Self {
            page: page.max(1),
            per_page: per_page.clamp(1, 100),
        }
    }

    /// One-based page number.
    pub fn page(self) -> u32 {
        self.page
    }

    /// Number of rows per page.
    pub fn per_page(self) -> u32 {
        self.per_page
    }

    /// SQL OFFSET value.
    pub fn offset(self) -> u64 {
        u64::from(self.page.saturating_sub(1)) * u64::from(self.per_page)
    }

    /// SQL LIMIT value.
    pub fn limit(self) -> u32 {
        self.per_page
    }

    /// Number of pages for a total row count.
    pub fn total_pages(self, total: u64) -> u64 {
        total.div_ceil(u64::from(self.per_page))
    }
}

/// One page of rows and its stable pagination coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    /// Rows on this page.
    pub items: Vec<T>,
    /// One-based page number.
    pub page: u32,
    /// Rows requested per page.
    pub per_page: u32,
    /// Total matching rows, when the caller computed it.
    #[schemars(with = "Option<keldstone::SafeU53>")]
    pub total: Option<u64>,
}

/// Opaque keyset cursor token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    token: String,
}

impl Cursor {
    /// Encode a serializable keyset value as an opaque base64url token.
    pub fn encode<T: Serialize>(value: &T) -> Result<Self, CursorError> {
        let payload = serde_json::to_vec(value).map_err(|_| CursorError::Encode)?;
        Ok(Self {
            token: URL_SAFE_NO_PAD.encode(payload),
        })
    }

    /// Decode a cursor token into the application's keyset type.
    pub fn decode<T: DeserializeOwned>(&self) -> Result<T, CursorError> {
        let bytes = URL_SAFE_NO_PAD
            .decode(self.token.as_bytes())
            .map_err(|_| CursorError::Invalid)?;
        serde_json::from_slice(&bytes).map_err(|_| CursorError::Invalid)
    }

    /// Borrow the opaque token.
    pub fn as_str(&self) -> &str {
        &self.token
    }

    /// Parse an opaque token from a request.
    pub fn parse(token: impl AsRef<str>) -> Result<Self, CursorError> {
        let token = token.as_ref().trim();
        if token.is_empty() || token.len() > 4096 {
            return Err(CursorError::Invalid);
        }
        Ok(Self {
            token: token.to_owned(),
        })
    }
}

/// Cursor query parameters for list endpoints.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema, keldstone::Input)]
pub struct CursorParams {
    /// Opaque cursor returned by the previous page.
    #[serde(default)]
    #[input(query)]
    pub cursor: Option<String>,
    /// Requested page size, clamped to `1..=100`.
    #[serde(default)]
    #[input(query)]
    pub limit: Option<u32>,
}

impl CursorParams {
    /// Clamp the requested page size to the framework's bounded range.
    pub fn limit(&self) -> u32 {
        self.limit.unwrap_or(20).clamp(1, 100)
    }

    /// Decode the cursor, if present.
    pub fn decode<T: DeserializeOwned>(&self) -> Result<Option<T>, CursorError> {
        self.cursor
            .as_deref()
            .map(|token| Cursor::parse(token)?.decode())
            .transpose()
    }
}

/// One cursor-paginated result page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CursorPage<T> {
    /// Rows on this page.
    pub items: Vec<T>,
    /// Cursor for the next page, when another row exists.
    pub next_cursor: Option<String>,
    /// Number of rows requested for this page.
    pub limit: u32,
}

impl<T> CursorPage<T> {
    /// Build a page from a limit-plus-one query result.
    pub fn from_rows<F>(mut rows: Vec<T>, limit: u32, cursor_for: F) -> Result<Self, CursorError>
    where
        F: FnOnce(&T) -> Result<Cursor, CursorError>,
    {
        let limit = limit.clamp(1, 100) as usize;
        let next_cursor = if rows.len() > limit {
            rows.truncate(limit);
            rows.last()
                .map(cursor_for)
                .transpose()?
                .map(|cursor| cursor.token)
        } else {
            None
        };
        Ok(Self {
            items: rows,
            next_cursor,
            limit: limit as u32,
        })
    }
}

/// A cursor token or keyset value could not be encoded/decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CursorError {
    /// Encoding failed.
    Encode,
    /// The token was malformed or did not match the expected keyset type.
    Invalid,
}

impl fmt::Display for CursorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Encode => "cursor could not be encoded",
            Self::Invalid => "cursor is invalid",
        })
    }
}

impl std::error::Error for CursorError {}

impl IntoResponse for CursorError {
    fn into_response(self) -> Response {
        ProblemDetails::new(http::StatusCode::BAD_REQUEST, "Bad Request")
            .with_detail(self.to_string())
            .into_response()
    }
}

impl<T> Page<T> {
    /// Construct a page from rows and an optional total.
    pub fn new(items: Vec<T>, pagination: Pagination, total: Option<u64>) -> Self {
        Self {
            items,
            page: pagination.page(),
            per_page: pagination.per_page(),
            total,
        }
    }

    /// Total pages when the total is known.
    pub fn total_pages(&self) -> Option<u64> {
        self.total
            .map(|total| Pagination::new(self.page, self.per_page).total_pages(total))
    }
}

/// A SQLx error mapped for Keldstone handlers.
#[derive(Debug)]
pub struct DbError(sqlx::Error);

impl DbError {
    /// Borrow the underlying SQLx error.
    pub fn as_sqlx(&self) -> &sqlx::Error {
        &self.0
    }

    /// Consume the wrapper and return the SQLx error.
    pub fn into_sqlx(self) -> sqlx::Error {
        self.0
    }
}

impl fmt::Display for DbError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for DbError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<sqlx::Error> for DbError {
    fn from(error: sqlx::Error) -> Self {
        Self(error)
    }
}

impl IntoResponse for DbError {
    fn into_response(self) -> Response {
        // Do not reflect database errors to clients; SQL details belong in
        // server-side logs controlled by the application.
        ProblemDetails::new(
            http::StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
        )
        .with_detail("database operation failed")
        .into_response()
    }
}

/// A cloneable wrapper around an application-owned SQLx pool.
pub struct Database<DB>
where
    DB: SqlxDatabase,
{
    pool: Pool<DB>,
}

impl<DB> fmt::Debug for Database<DB>
where
    DB: SqlxDatabase,
{
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Database")
            .field("pool", &"Pool(..)")
            .finish()
    }
}

impl<DB> Clone for Database<DB>
where
    DB: SqlxDatabase,
{
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB> Database<DB>
where
    DB: SqlxDatabase,
{
    /// Wrap an existing SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Borrow the underlying pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }

    /// Consume the wrapper and return the pool.
    pub fn into_pool(self) -> Pool<DB> {
        self.pool
    }

    /// Close the pool.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Begin a transaction.
    pub async fn begin(&self) -> Result<Transaction<'_, DB>, DbError> {
        self.pool.begin().await.map_err(DbError)
    }

    /// Run a simple connectivity check.
    pub async fn ping(&self) -> Result<(), DbError>
    where
        for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
        <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    {
        sqlx::query("SELECT 1")
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(DbError)
    }
}

impl<DB> Deref for Database<DB>
where
    DB: SqlxDatabase,
{
    type Target = Pool<DB>;

    fn deref(&self) -> &Self::Target {
        &self.pool
    }
}

impl<DB> From<Pool<DB>> for Database<DB>
where
    DB: SqlxDatabase,
{
    fn from(pool: Pool<DB>) -> Self {
        Self::new(pool)
    }
}

/// Run application-owned SQLx migrations from a directory.
///
/// Enable the `migrate` feature. This is an explicit opt-in schema mutation;
/// the caller owns the pool, migration files, and driver features. SQLx applies
/// pending migrations in version order, records each version in
/// `_sqlx_migrations`, and skips already-applied versions, so repeated calls
/// are idempotent. SQLx serializes concurrent migrators with a PostgreSQL
/// advisory lock or MySQL `GET_LOCK`; SQLite has no separate migration lock
/// and relies on database locking, so concurrent SQLite runs may fail with
/// busy/locked errors instead of applying a migration twice. A failed or
/// partially applied migration blocks later runs until it is repaired.
///
/// Prefer running this from a deploy job or another explicit operational step.
/// The startup guard APIs ([`verify_startup`],
/// [`ensure_migrations_up_to_date`], and [`migration_readiness`]) never call
/// this function and never mutate the schema.
#[cfg(feature = "migrate")]
pub async fn run_migrations<DB>(
    pool: &Pool<DB>,
    directory: impl AsRef<Path>,
) -> Result<(), MigrationError>
where
    DB: SqlxDatabase,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    <DB as SqlxDatabase>::Connection: sqlx::migrate::Migrate,
{
    let directory = directory.as_ref();
    let migrator = sqlx::migrate::Migrator::new(directory)
        .await
        .map_err(MigrationError)?;
    migrator.run(pool).await.map_err(MigrationError)
}

/// A migration execution failure mapped for Keldstone applications.
#[cfg(feature = "migrate")]
#[derive(Debug)]
pub struct MigrationError(sqlx::migrate::MigrateError);

#[cfg(feature = "migrate")]
impl fmt::Display for MigrationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[cfg(feature = "migrate")]
impl std::error::Error for MigrationError {}

#[cfg(feature = "migrate")]
impl IntoResponse for MigrationError {
    fn into_response(self) -> Response {
        ProblemDetails::new(
            http::StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
        )
        .with_detail("database migration failed")
        .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn page_contract(_ctx: keldstone::Ctx<(), ()>) -> keldstone::Json<Page<u32>> {
        unreachable!("contract tests do not serve requests")
    }

    async fn cursor_page_contract(
        _ctx: keldstone::Ctx<(), ()>,
    ) -> keldstone::Json<CursorPage<u32>> {
        unreachable!("contract tests do not serve requests")
    }

    #[test]
    fn page_lowers_to_a_manifest_safe_schema() {
        let mut app = keldstone::App::new(());
        app.get("/page")
            .input::<()>()
            .operation_id("contractPage")
            .handle(page_contract)
            .unwrap();
        app.get("/cursor-page")
            .input::<()>()
            .operation_id("contractCursorPage")
            .handle(cursor_page_contract)
            .unwrap();
        app.contract_manifest_v5()
            .expect("Page.total must stay JavaScript-safe in HTTP contracts");
    }

    #[tokio::test]
    async fn wrapper_pings_and_exposes_the_pool() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let database = Database::new(pool);
        database.ping().await.unwrap();
        let value: i64 = sqlx::query_scalar("SELECT 1")
            .fetch_one(database.pool())
            .await
            .unwrap();
        assert_eq!(value, 1);
        let cloned = database.clone();
        assert_eq!(cloned.pool().size(), 1);
    }

    #[test]
    fn errors_map_to_a_safe_problem_response() {
        let error = DbError::from(sqlx::Error::RowNotFound);
        let response = error.into_response();
        assert_eq!(response.status(), http::StatusCode::INTERNAL_SERVER_ERROR);
        let keldstone::ResponseBody::Full(body) = response.into_body() else {
            panic!("expected full body");
        };
        let text = std::str::from_utf8(body.as_ref()).unwrap();
        assert!(text.contains("database operation failed"));
        assert!(!text.contains("RowNotFound"));
    }

    #[test]
    fn pagination_clamps_and_computes_offsets() {
        assert_eq!(Pagination::new(0, 0), Pagination::new(1, 1));
        let pagination = Pagination::new(3, 250);
        assert_eq!(pagination.page(), 3);
        assert_eq!(pagination.per_page(), 100);
        assert_eq!(pagination.offset(), 200);
        assert_eq!(pagination.limit(), 100);
        assert_eq!(pagination.total_pages(201), 3);
        let page = Page::new(vec!["a"], pagination, Some(201));
        assert_eq!(page.total_pages(), Some(3));
        assert_eq!(page.page, 3);
    }

    #[test]
    fn cursor_pages_round_trip_and_clamp_limits() {
        let cursor = Cursor::encode(&("2026-01-01", 42_u64)).unwrap();
        assert_eq!(
            cursor.decode::<(String, u64)>().unwrap(),
            ("2026-01-01".to_owned(), 42)
        );
        assert!(
            Cursor::parse("not-a-cursor")
                .unwrap()
                .decode::<(String, u64)>()
                .is_err()
        );

        let params = CursorParams {
            cursor: Some(cursor.as_str().to_owned()),
            limit: Some(500),
        };
        assert_eq!(params.limit(), 100);
        assert_eq!(
            params.decode::<(String, u64)>().unwrap(),
            Some(("2026-01-01".to_owned(), 42))
        );

        let page = CursorPage::from_rows(vec!["a", "b", "c"], 2, Cursor::encode).unwrap();
        assert_eq!(page.items, vec!["a", "b"]);
        assert!(page.next_cursor.is_some());
        assert_eq!(page.limit, 2);
    }

    #[test]
    fn page_and_cursor_page_serialize() {
        let page = Page::new(vec!["a".to_owned()], Pagination::new(1, 10), Some(1));
        let value = serde_json::to_value(&page).unwrap();
        assert_eq!(value["items"], serde_json::json!(["a"]));
        assert_eq!(value["perPage"], 10);
        assert_eq!(value["page"], 1);
        let page_roundtrip: Page<String> = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(page_roundtrip, page);
        let cursor_page = CursorPage {
            items: vec!["a"],
            next_cursor: None,
            limit: 10,
        };
        let value = serde_json::to_value(&cursor_page).unwrap();
        assert_eq!(value["nextCursor"], serde_json::Value::Null);
        assert!(
            schemars::schema_for!(CursorPage<String>)
                .as_object()
                .is_some()
        );
    }
}
