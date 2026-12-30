//! Fixed PostgreSQL lease schema SQL.
//!
//! The Redis and in-memory backends need no schema. PostgreSQL deployments can
//! apply these statements through an application migration instead of calling
//! `PostgresLeaseBackend::initialize_schema`.

/// SQL that creates the PostgreSQL lease table when missing.
///
/// The table stores one row per active lease. Fencing tokens come from
/// [`POSTGRES_LEASE_SEQUENCE_SQL`], so deleting released or expired rows does
/// not reset token monotonicity.
pub const POSTGRES_LEASE_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS keldstone_leases (
    namespace VARCHAR(64) NOT NULL,
    name VARCHAR(200) NOT NULL,
    owner VARCHAR(64) NOT NULL,
    fencing_token BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    PRIMARY KEY (namespace, name)
)
"#;

/// SQL that creates the PostgreSQL fencing-token sequence when missing.
///
/// Do not drop or reset this sequence while old fencing tokens may still be
/// recognized by downstream resources.
pub const POSTGRES_LEASE_SEQUENCE_SQL: &str =
    "CREATE SEQUENCE IF NOT EXISTS keldstone_lease_token_seq";

/// Fixed PostgreSQL lease schema in creation order.
///
/// The sequence is created first so the lease table and its runtime fencing
/// operations can rely on it. Both statements are idempotent.
pub const POSTGRES_LEASE_SCHEMA_SQL: &[&str] =
    &[POSTGRES_LEASE_SEQUENCE_SQL, POSTGRES_LEASE_TABLE_SQL];
