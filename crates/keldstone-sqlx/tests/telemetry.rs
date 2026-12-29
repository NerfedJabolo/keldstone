//! SQLx statement-logging behavior and driver compilation tests.
//!
//! The behavior test installs a process-wide `log` capture logger and is gated
//! on the `sqlite` feature. The remaining tests only compile driver options.

#![cfg(all(
    feature = "telemetry",
    any(feature = "sqlite", feature = "postgres", feature = "mysql")
))]

use std::str::FromStr;

use keldstone_sqlx::{SqlxStatementLogging, StatementLogLevel, configure_statement_logging};

#[cfg(feature = "sqlite")]
mod sqlite {
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    use super::*;
    use keldstone_sqlx::SQLX_QUERY_LOG_TARGET;
    use sqlx::ConnectOptions as _;

    #[derive(Debug)]
    struct Captured {
        level: log::Level,
        target: String,
        message: String,
    }

    struct CaptureLogger;

    static CAPTURE: CaptureLogger = CaptureLogger;
    static RECORDS: OnceLock<Mutex<Vec<Captured>>> = OnceLock::new();

    impl log::Log for CaptureLogger {
        fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &log::Record<'_>) {
            records().lock().expect("capture log mutex").push(Captured {
                level: record.level(),
                target: record.target().to_owned(),
                message: record.args().to_string(),
            });
        }

        fn flush(&self) {}
    }

    fn records() -> &'static Mutex<Vec<Captured>> {
        RECORDS.get_or_init(|| Mutex::new(Vec::new()))
    }

    fn install_logger() {
        log::set_logger(&CAPTURE).expect("install capture log logger");
        log::set_max_level(log::LevelFilter::Trace);
    }

    fn take_sqlx_records() -> Vec<Captured> {
        records()
            .lock()
            .expect("capture log mutex")
            .drain(..)
            .filter(|record| record.target == SQLX_QUERY_LOG_TARGET)
            .collect()
    }

    async fn run_query(options: sqlx::sqlite::SqliteConnectOptions) -> Vec<Captured> {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("connect to SQLite");
        // Ignore any connection setup events; only the test query matters.
        let _ = take_sqlx_records();
        let value: i64 = sqlx::query_scalar("SELECT 42 AS answer")
            .fetch_one(&pool)
            .await
            .expect("run test query");
        assert_eq!(value, 42);
        let captured = take_sqlx_records();
        pool.close().await;
        captured
    }

    #[tokio::test]
    async fn helper_defaults_off_and_maps_statement_and_slow_levels() {
        use sqlx::sqlite::SqliteConnectOptions;

        install_logger();

        // SQLx itself logs statements at Debug when a connection option enables
        // it. This baseline also proves that the capture harness sees SQLx's
        // events.
        let options = SqliteConnectOptions::from_str("sqlite::memory:")
            .unwrap()
            .log_statements(log::LevelFilter::Debug)
            .log_slow_statements(log::LevelFilter::Off, Duration::from_secs(3600));
        let captured = run_query(options).await;
        assert!(
            captured.iter().any(|record| {
                record.level == log::Level::Debug
                    && record.message.contains("SELECT 42 AS answer")
                    && record.message.contains("rows_returned")
            }),
            "expected statement log from SQLx, got {captured:?}"
        );

        // Applying the helper's disabled default explicitly overrides SQLx's
        // default statement logging.
        let options = configure_statement_logging(
            SqliteConnectOptions::from_str("sqlite::memory:").unwrap(),
            &SqlxStatementLogging::default(),
        );
        let captured = run_query(options).await;
        assert!(
            captured.is_empty(),
            "disabled logging produced {captured:?}"
        );

        // A configured statement level logs SQL text and row counts.
        let options = configure_statement_logging(
            SqliteConnectOptions::from_str("sqlite::memory:").unwrap(),
            &SqlxStatementLogging::default().with_statement_level(StatementLogLevel::Debug),
        );
        let captured = run_query(options).await;
        assert!(
            captured.iter().any(|record| {
                record.level == log::Level::Debug
                    && record.message.contains("SELECT 42 AS answer")
                    && record.message.contains("rows_returned")
            }),
            "expected statement log from configured level, got {captured:?}"
        );

        // A high slow threshold does not classify the fast query as slow. The
        // slow level is independent of statement logging.
        let options = configure_statement_logging(
            SqliteConnectOptions::from_str("sqlite::memory:").unwrap(),
            &SqlxStatementLogging::default()
                .with_slow_statement_level(StatementLogLevel::Warn, Duration::from_secs(3600)),
        );
        let captured = run_query(options).await;
        assert!(
            captured.is_empty(),
            "high slow threshold produced {captured:?}"
        );

        // A zero threshold classifies every statement as slow, even with normal
        // statement logging off.
        let options = configure_statement_logging(
            SqliteConnectOptions::from_str("sqlite::memory:").unwrap(),
            &SqlxStatementLogging::default()
                .with_slow_statement_level(StatementLogLevel::Warn, Duration::ZERO),
        );
        let captured = run_query(options).await;
        assert!(
            captured.iter().any(|record| {
                record.level == log::Level::Warn
                    && record.message.contains("SELECT 42 AS answer")
                    && record.message.contains("slow statement")
            }),
            "expected slow-statement log, got {captured:?}"
        );
    }

    #[test]
    fn configures_sqlite_connect_options() {
        use sqlx::sqlite::SqliteConnectOptions;

        let options = configure_statement_logging(
            SqliteConnectOptions::from_str("sqlite::memory:").unwrap(),
            &SqlxStatementLogging::default().with_statement_level(StatementLogLevel::Trace),
        );
        let _ = options;
    }
}

#[cfg(feature = "postgres")]
#[test]
fn configures_postgres_connect_options() {
    use sqlx::postgres::PgConnectOptions;

    let options = configure_statement_logging(
        PgConnectOptions::from_str("postgres://localhost/app").unwrap(),
        &SqlxStatementLogging::default().with_statement_level(StatementLogLevel::Trace),
    );
    let _ = options;
}

#[cfg(feature = "mysql")]
#[test]
fn configures_mysql_connect_options() {
    use sqlx::mysql::MySqlConnectOptions;

    let options = configure_statement_logging(
        MySqlConnectOptions::from_str("mysql://localhost/app").unwrap(),
        &SqlxStatementLogging::default().with_statement_level(StatementLogLevel::Trace),
    );
    let _ = options;
}
