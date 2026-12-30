//! Fixed-schema SQL for durable jobs and per-queue rate limits.
//!
//! Applications that own migrations can execute these statements directly
//! instead of calling the backend setup helpers. The SQLite, PostgreSQL, and
//! MySQL variants differ in column types and index definitions; use the
//! matching slice for the configured SQLx driver.

/// DDL for the SQLite jobs table.
pub const SQLITE_JOBS_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    queue TEXT NOT NULL,
    payload TEXT NOT NULL,
    trace_parent TEXT,
    trace_state TEXT,
    priority INTEGER NOT NULL,
    status TEXT NOT NULL,
    run_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL,
    max_attempts INTEGER NOT NULL,
    retry_backoff_ms INTEGER NOT NULL,
    timeout_ms INTEGER,
    unique_key TEXT,
    unique_until INTEGER,
    worker_id TEXT,
    lease_until INTEGER,
    last_error TEXT,
    created_at INTEGER NOT NULL,
    finished_at INTEGER,
    retention_ms INTEGER,
    retain_until INTEGER
)
"#;

/// Index used by the SQLite worker claim query.
pub const SQLITE_JOBS_INDEX_SQL: &str = r#"
CREATE INDEX IF NOT EXISTS keldstone_jobs_claim
ON keldstone_jobs (status, queue, priority DESC, run_at, id)
"#;

/// DDL for the SQLite per-queue rate-limit state table.
///
/// Concurrency limits count running rows in `keldstone_jobs`; this table holds
/// only fixed-window rate state. Create it before enabling queue rate limits.
pub const SQLITE_JOBS_QUEUE_STATE_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_jobs_queue_state (
    queue TEXT PRIMARY KEY NOT NULL,
    rate_window_start INTEGER NOT NULL DEFAULT 0,
    rate_window_ms INTEGER NOT NULL DEFAULT 0,
    rate_count INTEGER NOT NULL DEFAULT 0
)
"#;

/// Fixed SQLite jobs schema in creation order.
pub const SQLITE_JOBS_SCHEMA_SQL: &[&str] = &[
    SQLITE_JOBS_TABLE_SQL,
    SQLITE_JOBS_INDEX_SQL,
    SQLITE_JOBS_QUEUE_STATE_TABLE_SQL,
];

/// PostgreSQL jobs DDL.
pub const POSTGRES_JOBS_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_jobs (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    queue VARCHAR(255) NOT NULL,
    payload TEXT NOT NULL,
    trace_parent TEXT,
    trace_state TEXT,
    priority BIGINT NOT NULL,
    status VARCHAR(16) NOT NULL,
    run_at BIGINT NOT NULL,
    attempts BIGINT NOT NULL,
    max_attempts BIGINT NOT NULL,
    retry_backoff_ms BIGINT NOT NULL,
    timeout_ms BIGINT,
    unique_key VARCHAR(255),
    unique_until BIGINT,
    worker_id VARCHAR(255),
    lease_until BIGINT,
    last_error TEXT,
    created_at BIGINT NOT NULL,
    finished_at BIGINT,
    retention_ms BIGINT,
    retain_until BIGINT
)
"#;

/// PostgreSQL jobs index.
pub const POSTGRES_JOBS_INDEX_SQL: &str = r#"
CREATE INDEX IF NOT EXISTS keldstone_jobs_claim
ON keldstone_jobs (status, queue, priority DESC, run_at, id)
"#;

/// PostgreSQL per-queue rate-limit state DDL.
pub const POSTGRES_JOBS_QUEUE_STATE_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_jobs_queue_state (
    queue VARCHAR(255) PRIMARY KEY NOT NULL,
    rate_window_start BIGINT NOT NULL DEFAULT 0,
    rate_window_ms BIGINT NOT NULL DEFAULT 0,
    rate_count BIGINT NOT NULL DEFAULT 0
)
"#;

/// Fixed PostgreSQL jobs schema in creation order.
pub const POSTGRES_JOBS_SCHEMA_SQL: &[&str] = &[
    POSTGRES_JOBS_TABLE_SQL,
    POSTGRES_JOBS_INDEX_SQL,
    POSTGRES_JOBS_QUEUE_STATE_TABLE_SQL,
];

/// MySQL jobs DDL (including the claim index).
pub const MYSQL_JOBS_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_jobs (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    queue VARCHAR(255) NOT NULL,
    payload LONGTEXT NOT NULL,
    trace_parent TEXT,
    trace_state TEXT,
    priority BIGINT NOT NULL,
    status VARCHAR(16) NOT NULL,
    run_at BIGINT NOT NULL,
    attempts BIGINT NOT NULL,
    max_attempts BIGINT NOT NULL,
    retry_backoff_ms BIGINT NOT NULL,
    timeout_ms BIGINT,
    unique_key VARCHAR(255),
    unique_until BIGINT,
    worker_id VARCHAR(255),
    lease_until BIGINT,
    last_error TEXT,
    created_at BIGINT NOT NULL,
    finished_at BIGINT,
    retention_ms BIGINT,
    retain_until BIGINT,
    INDEX keldstone_jobs_claim (status, queue, priority, run_at, id)
)
"#;

/// MySQL per-queue rate-limit state DDL.
pub const MYSQL_JOBS_QUEUE_STATE_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_jobs_queue_state (
    queue VARCHAR(255) PRIMARY KEY NOT NULL,
    rate_window_start BIGINT NOT NULL DEFAULT 0,
    rate_window_ms BIGINT NOT NULL DEFAULT 0,
    rate_count BIGINT NOT NULL DEFAULT 0
)
"#;

/// Fixed MySQL jobs schema in creation order.
pub const MYSQL_JOBS_SCHEMA_SQL: &[&str] =
    &[MYSQL_JOBS_TABLE_SQL, MYSQL_JOBS_QUEUE_STATE_TABLE_SQL];
