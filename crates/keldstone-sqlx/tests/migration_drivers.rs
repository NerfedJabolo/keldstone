#![cfg(all(feature = "migrate", any(feature = "postgres", feature = "mysql")))]

//! Database-driver migration startup-guard tests.
//!
//! SQLite coverage lives in `tests/migrations.rs`. PostgreSQL and MySQL tests
//! are enabled by their Cargo features and skip unless the corresponding URL is
//! present:
//!
//! ```sh
//! KELDSTONE_TEST_POSTGRES_URL=postgres://... cargo test -p keldstone-sqlx \
//!   --features migrate,postgres --test migration_drivers
//! KELDSTONE_TEST_MYSQL_URL=mysql://... cargo test -p keldstone-sqlx \
//!   --features migrate,mysql --test migration_drivers
//! ```
//!
//! Each test uses a uniquely named schema (PostgreSQL) or database (MySQL) and
//! drops it after the assertions. The account behind the URL needs privileges
//! to create and drop that schema or database.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use keldstone_sqlx::{MigrationReadiness, migration_readiness, run_migrations, verify_startup};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);
static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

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
            "keldstone-migration-driver-{name}-{}-{stamp}-{sequence}",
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
}

impl Drop for MigrationDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn unique_identifier(prefix: &str) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let sequence = NEXT_DATABASE.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{}_{stamp}_{sequence}", std::process::id())
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_guard_round_trip_in_isolated_schema() {
    use sqlx::postgres::PgPoolOptions;

    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        eprintln!(
            "skipping PostgreSQL migration guard test: KELDSTONE_TEST_POSTGRES_URL is not set"
        );
        return;
    };
    let directory = MigrationDir::new("postgres");
    directory.write(
        "0001_create_users.sql",
        "CREATE TABLE users (id BIGINT PRIMARY KEY);",
    );
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("connect to PostgreSQL");
    let schema = unique_identifier("keldstone_migrations_test");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .expect("create test schema");

    let guarded_pool = {
        let schema = schema.clone();
        PgPoolOptions::new()
            .max_connections(1)
            .after_connect(move |connection, _| {
                let schema = schema.clone();
                Box::pin(async move {
                    sqlx::query("SELECT set_config('search_path', $1, false)")
                        .bind(schema)
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect(&url)
            .await
    };
    let outcome = match guarded_pool {
        Ok(pool) => {
            let task_pool = pool.clone();
            let path = directory.path().to_path_buf();
            let join = tokio::spawn(async move {
                let before = migration_readiness(&task_pool, &path)
                    .await
                    .expect("inspect pending PostgreSQL migrations");
                assert_eq!(before.readiness, MigrationReadiness::Pending);
                assert!(!before.table_exists);
                let error = verify_startup(&task_pool, &path)
                    .await
                    .expect_err("pending PostgreSQL migrations must fail closed");
                assert_eq!(error.readiness(), Some(MigrationReadiness::Pending));
                run_migrations(&task_pool, &path)
                    .await
                    .expect("apply PostgreSQL migrations");
                let after = verify_startup(&task_pool, &path)
                    .await
                    .expect("healthy PostgreSQL startup");
                assert_eq!(after.readiness, MigrationReadiness::UpToDate);
                assert!(after.table_exists);
                assert_eq!(after.counts.applied, 1);
            })
            .await;
            let _ = pool.close().await;
            join.map_err(|error| error.to_string())
        }
        Err(error) => Err(error.to_string()),
    };

    let cleanup = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA IF EXISTS {schema} CASCADE"
    )))
    .execute(&admin)
    .await
    .map(|_| ())
    .map_err(|error| error.to_string());
    let _ = admin.close().await;

    if let Err(error) = outcome {
        panic!("PostgreSQL migration guard test failed before cleanup: {error}");
    }
    if let Err(error) = cleanup {
        panic!("could not drop PostgreSQL migration guard test schema: {error}");
    }
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_guard_round_trip_in_isolated_database() {
    use std::str::FromStr;

    use sqlx::mysql::{MySqlConnectOptions, MySqlPoolOptions};

    let Ok(url) = std::env::var("KELDSTONE_TEST_MYSQL_URL") else {
        eprintln!("skipping MySQL migration guard test: KELDSTONE_TEST_MYSQL_URL is not set");
        return;
    };
    let directory = MigrationDir::new("mysql");
    directory.write(
        "0001_create_users.sql",
        "CREATE TABLE users (id BIGINT PRIMARY KEY);",
    );
    let options = MySqlConnectOptions::from_str(&url).expect("parse MySQL URL");
    let admin = MySqlPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await
        .expect("connect to MySQL");
    let database = unique_identifier("keldstone_migrations_test");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(&admin)
        .await
        .expect("create test database");

    let guarded_pool = MySqlPoolOptions::new()
        .max_connections(1)
        .connect_with(options.database(&database))
        .await;
    let outcome = match guarded_pool {
        Ok(pool) => {
            let task_pool = pool.clone();
            let path = directory.path().to_path_buf();
            let join = tokio::spawn(async move {
                let before = migration_readiness(&task_pool, &path)
                    .await
                    .expect("inspect pending MySQL migrations");
                assert_eq!(before.readiness, MigrationReadiness::Pending);
                assert!(!before.table_exists);
                let error = verify_startup(&task_pool, &path)
                    .await
                    .expect_err("pending MySQL migrations must fail closed");
                assert_eq!(error.readiness(), Some(MigrationReadiness::Pending));
                run_migrations(&task_pool, &path)
                    .await
                    .expect("apply MySQL migrations");
                let after = verify_startup(&task_pool, &path)
                    .await
                    .expect("healthy MySQL startup");
                assert_eq!(after.readiness, MigrationReadiness::UpToDate);
                assert!(after.table_exists);
                assert_eq!(after.counts.applied, 1);
            })
            .await;
            let _ = pool.close().await;
            join.map_err(|error| error.to_string())
        }
        Err(error) => Err(error.to_string()),
    };

    let cleanup = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {database}"
    )))
    .execute(&admin)
    .await
    .map(|_| ())
    .map_err(|error| error.to_string());
    let _ = admin.close().await;

    if let Err(error) = outcome {
        panic!("MySQL migration guard test failed before cleanup: {error}");
    }
    if let Err(error) = cleanup {
        panic!("could not drop MySQL migration guard test database: {error}");
    }
}
