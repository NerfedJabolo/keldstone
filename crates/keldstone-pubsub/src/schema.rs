//! Fixed PostgreSQL presence schema SQL.
//!
//! The local and Redis presence backends need no schema. PostgreSQL presence
//! runs this DDL on connect; applications can also include it in a migration.

/// SQL that creates the shared PostgreSQL presence table when missing.
pub const POSTGRES_PRESENCE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS keldstone_presence (\
prefix VARCHAR(120) NOT NULL, \
topic VARCHAR(255) NOT NULL, \
connection_id VARCHAR(64) NOT NULL, \
key VARCHAR(255) NOT NULL, \
metadata TEXT NOT NULL, \
expires_at BIGINT NOT NULL, \
PRIMARY KEY (prefix, topic, connection_id))";

/// Fixed PostgreSQL presence schema.
pub const POSTGRES_PRESENCE_SCHEMA_SQL: &[&str] = &[POSTGRES_PRESENCE_TABLE_SQL];
