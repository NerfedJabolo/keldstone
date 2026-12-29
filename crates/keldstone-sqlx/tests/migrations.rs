#![cfg(feature = "migrate")]

//! SQLite migration startup-guard tests.
//!
//! Every test uses an in-memory SQLite database and a unique temporary
//! migration directory. No schema survives the test.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use keldstone_sqlx::{
    MIGRATIONS_TABLE, MigrationCounts, MigrationReadiness, MigrationStartupError, MigrationState,
    ensure_migrations_up_to_date, migration_readiness, run_migrations, verify_startup,
};
use sqlx::SqlitePool;
use sqlx::sqlite::SqlitePoolOptions;

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct MigrationDir {
    path: PathBuf,
}

impl MigrationDir {
    fn new(name: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "keldstone-migration-guard-{name}-{}-{stamp}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, name: &str, sql: &str) {
        std::fs::write(self.path.join(name), sql).unwrap();
    }

    fn remove(&self, name: &str) {
        std::fs::remove_file(self.path.join(name)).unwrap();
    }
}

impl Drop for MigrationDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

async fn memory_pool() -> SqlitePool {
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap()
}

async fn table_exists(pool: &SqlitePool, table: &str) -> bool {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(table)
            .fetch_one(pool)
            .await
            .unwrap();
    count > 0
}

fn assert_safe_error(error: &MigrationStartupError, expected: MigrationReadiness) {
    assert_eq!(error.readiness(), Some(expected));
    let report = error.report().expect("not-ready error carries a report");
    assert_eq!(report.readiness, expected);
    assert!(!report.is_ready());
    assert!(!report.report.up_to_date());
}

#[tokio::test]
async fn empty_migration_set_is_safe_and_read_only() {
    let directory = MigrationDir::new("empty");
    let pool = memory_pool().await;

    let report = migration_readiness(&pool, directory.path()).await.unwrap();
    assert_eq!(report.readiness, MigrationReadiness::NoMigrations);
    assert!(report.is_ready());
    assert!(!report.table_exists);
    assert_eq!(report.counts, MigrationCounts::default());
    assert!(report.report.migrations.is_empty());
    assert!(report.report.verified);
    assert!(report.report.up_to_date());

    let verified = verify_startup(&pool, directory.path()).await.unwrap();
    assert_eq!(verified.readiness, MigrationReadiness::NoMigrations);

    let alias = ensure_migrations_up_to_date(&pool, directory.path())
        .await
        .unwrap();
    assert!(alias.is_ready());

    // The read-only guard must not initialize SQLx's migration table.
    assert!(!table_exists(&pool, MIGRATIONS_TABLE).await);
}

#[tokio::test]
async fn pending_migrations_fail_closed_without_creating_schema() {
    let directory = MigrationDir::new("pending");
    directory.write(
        "0001_create_users.sql",
        "CREATE TABLE users (id INTEGER PRIMARY KEY, note TEXT DEFAULT 'pending-sql-body-secret');",
    );
    let pool = memory_pool().await;

    let report = migration_readiness(&pool, directory.path()).await.unwrap();
    assert_eq!(report.readiness, MigrationReadiness::Pending);
    assert!(!report.is_ready());
    assert!(!report.table_exists);
    assert_eq!(report.counts.pending, 1);
    assert_eq!(report.counts.applied, 0);
    assert_eq!(report.report.pending, [1]);
    assert!(report.report.verified);
    assert!(!report.report.up_to_date());

    let error = verify_startup(&pool, directory.path()).await.unwrap_err();
    assert_safe_error(&error, MigrationReadiness::Pending);
    let details = error.report().unwrap();
    assert_eq!(details.counts.pending, 1);
    assert_eq!(details.report.pending, [1]);
    let message = error.to_string();
    assert!(message.contains("not ready"), "message was: {message}");
    assert!(
        message.contains("pending versions: 1 (create users)"),
        "message was: {message}"
    );
    assert!(
        !message.contains("pending-sql-body-secret"),
        "message leaked SQL body: {message}"
    );
    assert!(
        !message.contains("CREATE TABLE"),
        "message leaked SQL statement: {message}"
    );

    let alias = ensure_migrations_up_to_date(&pool, directory.path())
        .await
        .unwrap_err();
    assert_safe_error(&alias, MigrationReadiness::Pending);

    // Verification never applies migrations or creates either table.
    assert!(!table_exists(&pool, MIGRATIONS_TABLE).await);
    assert!(!table_exists(&pool, "users").await);
}

#[tokio::test]
async fn healthy_startup_accepts_applied_reversible_and_ordered_migrations() {
    let directory = MigrationDir::new("healthy");
    directory.write(
        "0010_add_users_email_index.sql",
        "CREATE INDEX users_email ON users (email);",
    );
    directory.write(
        "0002_add_posts.sql",
        "CREATE TABLE posts (id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL);",
    );
    directory.write(
        "0001_create_users.up.sql",
        "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL);",
    );
    directory.write("0001_create_users.down.sql", "DROP TABLE users;");
    let pool = memory_pool().await;

    let before = migration_readiness(&pool, directory.path()).await.unwrap();
    assert_eq!(before.readiness, MigrationReadiness::Pending);
    assert_eq!(before.report.pending, [1, 2, 10]);
    assert_eq!(
        before
            .report
            .migrations
            .iter()
            .map(|status| status.version)
            .collect::<Vec<_>>(),
        [1, 2, 10]
    );

    run_migrations(&pool, directory.path()).await.unwrap();

    let report = verify_startup(&pool, directory.path()).await.unwrap();
    assert_eq!(report.readiness, MigrationReadiness::UpToDate);
    assert!(report.is_ready());
    assert!(report.table_exists);
    assert_eq!(report.counts.applied, 3);
    assert_eq!(report.counts.pending, 0);
    assert_eq!(report.counts.dirty, 0);
    assert_eq!(report.counts.missing, 0);
    assert_eq!(report.counts.mismatch, 0);
    assert_eq!(report.counts.duplicate_versions, 0);
    assert!(report.report.verified);
    assert!(report.report.up_to_date());
    assert_eq!(
        report
            .report
            .migrations
            .iter()
            .map(|status| status.version)
            .collect::<Vec<_>>(),
        [1, 2, 10]
    );
    assert!(report.report.migrations[0].down_available);
    assert_eq!(report.report.migrations[0].state, MigrationState::Applied);
    assert!(!report.report.migrations[1].down_available);

    let alias = ensure_migrations_up_to_date(&pool, directory.path())
        .await
        .unwrap();
    assert!(alias.is_ready());

    assert!(table_exists(&pool, MIGRATIONS_TABLE).await);
    assert!(table_exists(&pool, "users").await);
    assert!(table_exists(&pool, "posts").await);
}

#[tokio::test]
async fn dirty_migration_blocks_startup() {
    let directory = MigrationDir::new("dirty");
    directory.write(
        "0001_create_users.sql",
        "CREATE TABLE users (id INTEGER PRIMARY KEY);",
    );
    directory.write(
        "0002_add_email.sql",
        "ALTER TABLE users ADD COLUMN email TEXT;",
    );
    let pool = memory_pool().await;
    run_migrations(&pool, directory.path()).await.unwrap();
    sqlx::query("UPDATE _sqlx_migrations SET success = 0 WHERE version = 2")
        .execute(&pool)
        .await
        .unwrap();

    let report = migration_readiness(&pool, directory.path()).await.unwrap();
    assert_eq!(report.readiness, MigrationReadiness::Dirty);
    assert_eq!(report.report.dirty, Some(2));
    assert_eq!(report.counts.dirty, 1);
    assert!(!report.report.verified);

    let error = verify_startup(&pool, directory.path()).await.unwrap_err();
    assert_safe_error(&error, MigrationReadiness::Dirty);
    let message = error.to_string();
    assert!(
        message.contains("dirty version: 2"),
        "message was: {message}"
    );
}

#[tokio::test]
async fn missing_source_migrations_are_rejected_even_for_an_empty_directory() {
    let directory = MigrationDir::new("missing");
    directory.write(
        "0001_create_users.sql",
        "CREATE TABLE users (id INTEGER PRIMARY KEY);",
    );
    directory.write(
        "0002_add_email.sql",
        "ALTER TABLE users ADD COLUMN email TEXT;",
    );
    let pool = memory_pool().await;
    run_migrations(&pool, directory.path()).await.unwrap();

    directory.remove("0002_add_email.sql");
    let report = migration_readiness(&pool, directory.path()).await.unwrap();
    assert_eq!(report.readiness, MigrationReadiness::Missing);
    assert_eq!(report.counts.missing, 1);
    assert_eq!(
        report
            .report
            .migrations
            .iter()
            .find(|status| status.version == 2)
            .unwrap()
            .state,
        MigrationState::Missing
    );
    let error = verify_startup(&pool, directory.path()).await.unwrap_err();
    assert_safe_error(&error, MigrationReadiness::Missing);
    let message = error.to_string();
    assert!(
        message.contains("missing applied versions: 2"),
        "message was: {message}"
    );

    // An empty source directory with applied history is still missing history,
    // not the safe empty-database state.
    directory.remove("0001_create_users.sql");
    let report = migration_readiness(&pool, directory.path()).await.unwrap();
    assert_eq!(report.readiness, MigrationReadiness::Missing);
    assert_eq!(report.counts.missing, 2);
    assert!(report.report.pending.is_empty());
    assert!(!report.is_ready());
}

#[tokio::test]
async fn modified_checksum_is_rejected_without_sql_body_in_the_error() {
    let directory = MigrationDir::new("mismatch");
    directory.write(
        "0001_create_users.sql",
        "CREATE TABLE users (id INTEGER PRIMARY KEY);",
    );
    let pool = memory_pool().await;
    run_migrations(&pool, directory.path()).await.unwrap();

    directory.write(
        "0001_create_users.sql",
        "CREATE TABLE users (id INTEGER PRIMARY KEY, secret TEXT DEFAULT 'modified-sql-body-secret');",
    );

    let report = migration_readiness(&pool, directory.path()).await.unwrap();
    assert_eq!(report.readiness, MigrationReadiness::Mismatch);
    assert_eq!(report.counts.mismatch, 1);
    assert_eq!(report.report.migrations[0].checksum_ok, Some(false));
    assert!(!report.report.verified);

    let error = verify_startup(&pool, directory.path()).await.unwrap_err();
    assert_safe_error(&error, MigrationReadiness::Mismatch);
    let message = error.to_string();
    assert!(
        message.contains("modified applied versions: 1 (create users)"),
        "message was: {message}"
    );
    assert!(
        !message.contains("modified-sql-body-secret"),
        "message leaked SQL body: {message}"
    );
    assert!(
        !message.contains("CREATE TABLE"),
        "message leaked SQL statement: {message}"
    );
}

#[tokio::test]
async fn applied_migration_missing_its_up_file_is_rejected_even_with_a_down_file() {
    let directory = MigrationDir::new("missing-up-file");
    directory.write(
        "0001_create_users.up.sql",
        "CREATE TABLE users (id INTEGER PRIMARY KEY);",
    );
    directory.write("0001_create_users.down.sql", "DROP TABLE users;");
    let pool = memory_pool().await;
    run_migrations(&pool, directory.path()).await.unwrap();

    directory.remove("0001_create_users.up.sql");
    let report = migration_readiness(&pool, directory.path()).await.unwrap();
    assert_eq!(report.readiness, MigrationReadiness::Missing);
    assert_eq!(report.counts.missing, 1);
    assert_eq!(report.counts.applied, 0);
    assert!(report.report.pending.is_empty());
    assert_eq!(report.report.migrations[0].state, MigrationState::Missing);

    let error = verify_startup(&pool, directory.path()).await.unwrap_err();
    assert_safe_error(&error, MigrationReadiness::Missing);
    let message = error.to_string();
    assert!(
        message.contains("missing applied versions: 1"),
        "message was: {message}"
    );
}

#[tokio::test]
async fn duplicate_versions_are_rejected_without_creating_schema() {
    let directory = MigrationDir::new("duplicates");
    directory.write(
        "0001_create_users.sql",
        "CREATE TABLE users (id INTEGER PRIMARY KEY);",
    );
    directory.write(
        "0001_create_accounts.sql",
        "CREATE TABLE accounts (id INTEGER PRIMARY KEY);",
    );
    let pool = memory_pool().await;

    let report = migration_readiness(&pool, directory.path()).await.unwrap();
    assert_eq!(report.readiness, MigrationReadiness::DuplicateVersions);
    assert_eq!(report.duplicate_versions, [1]);
    assert_eq!(report.counts.duplicate_versions, 1);
    assert!(!report.table_exists);
    assert!(!report.is_ready());

    let error = verify_startup(&pool, directory.path()).await.unwrap_err();
    assert_safe_error(&error, MigrationReadiness::DuplicateVersions);
    let message = error.to_string();
    assert!(
        message.contains("duplicate versions: 1"),
        "message was: {message}"
    );
    assert!(!table_exists(&pool, MIGRATIONS_TABLE).await);
    assert!(!table_exists(&pool, "users").await);
    assert!(!table_exists(&pool, "accounts").await);
}

#[tokio::test]
async fn inspection_failure_is_a_safe_check_error() {
    let directory = MigrationDir::new("missing-directory");
    let missing = directory.path().join("does-not-exist");
    let pool = memory_pool().await;

    let error = verify_startup(&pool, &missing).await.unwrap_err();
    assert!(matches!(error, MigrationStartupError::Check(_)));
    assert_eq!(error.readiness(), None);
    assert!(error.report().is_none());
    assert!(
        error
            .to_string()
            .contains("could not inspect database migrations"),
        "message was: {error}"
    );
    assert!(!table_exists(&pool, MIGRATIONS_TABLE).await);
}
