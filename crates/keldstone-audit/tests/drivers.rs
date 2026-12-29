//! Database-driver audit tests.
//!
//! SQLite coverage lives in the crate unit tests. PostgreSQL and MySQL tests
//! are enabled by their Cargo features and skip unless the corresponding URL is
//! present:
//!
//! ```sh
//! KELDSTONE_TEST_POSTGRES_URL=postgres://... cargo test -p keldstone-audit \
//!   --features postgres --test drivers
//! KELDSTONE_TEST_MYSQL_URL=mysql://... cargo test -p keldstone-audit \
//!   --features mysql --test drivers
//! ```

#![cfg(all(feature = "sqlx", any(feature = "postgres", feature = "mysql")))]

use keldstone_audit::{
    AuditActor, AuditEvent, AuditOutcome, AuditQuery, AuditSink, RetentionPolicy, SqlxAuditSink,
    setup_audit,
};

fn event(
    id: &str,
    timestamp: u64,
    actor: AuditActor,
    action: &str,
    outcome: AuditOutcome,
) -> AuditEvent {
    let mut event = AuditEvent::new(actor, action, outcome);
    event.id = id.to_owned();
    event.timestamp = timestamp;
    event
}

fn seed_events() -> Vec<AuditEvent> {
    vec![
        event(
            "e1",
            100,
            AuditActor::User("u1".into()),
            "auth.login",
            AuditOutcome::Success,
        )
        .with_target("acct-1")
        .with_request_id("r1"),
        event(
            "e2",
            200,
            AuditActor::ApiKey("k1".into()),
            "api_key.revoke",
            AuditOutcome::Success,
        )
        .with_target("acct-2"),
        event(
            "e3",
            300,
            AuditActor::Anonymous,
            "auth.login",
            AuditOutcome::Denied,
        ),
        event(
            "e4",
            400,
            AuditActor::User("u2".into()),
            "user.update",
            AuditOutcome::Failure,
        )
        .with_target("acct-1"),
    ]
}

fn ids(page: keldstone_audit::AuditPage) -> Vec<String> {
    page.events.into_iter().map(|event| event.id).collect()
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_query_pagination_and_retention() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL audit test: KELDSTONE_TEST_POSTGRES_URL is not set");
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to PostgreSQL");
    setup_audit(&pool).await.expect("create audit schema");
    setup_audit(&pool)
        .await
        .expect("audit schema setup must be idempotent");
    sqlx::query("DELETE FROM keldstone_audit_events")
        .execute(&pool)
        .await
        .expect("clear audit table");

    let sink = SqlxAuditSink::new(pool.clone());
    for event in seed_events() {
        sink.record(event).await.unwrap();
    }
    assert_eq!(
        ids(sink.query(AuditQuery::new()).await.unwrap()),
        vec!["e4", "e3", "e2", "e1"]
    );
    assert_eq!(
        ids(sink
            .query(
                AuditQuery::new()
                    .with_action("auth.login")
                    .with_outcome(AuditOutcome::Denied)
            )
            .await
            .unwrap()),
        vec!["e3"]
    );
    assert_eq!(
        ids(sink
            .query(
                AuditQuery::new()
                    .with_from_timestamp(100)
                    .with_to_timestamp(300)
            )
            .await
            .unwrap()),
        vec!["e3", "e2", "e1"]
    );

    let first = sink.query(AuditQuery::new().with_limit(2)).await.unwrap();
    assert_eq!(ids(first.clone()), vec!["e4", "e3"]);
    let second = sink
        .query(
            AuditQuery::new()
                .with_limit(2)
                .with_cursor(first.next_cursor.unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(ids(second.clone()), vec!["e2", "e1"]);
    assert!(second.next_cursor.is_none());

    let report = sink
        .apply_retention(RetentionPolicy::new().older_than(200).keep_newest(1))
        .await
        .unwrap();
    assert_eq!(report.removed_by_age, 1);
    assert_eq!(report.removed_by_count, 2);
    assert_eq!(report.remaining, 1);
    assert_eq!(
        ids(sink.query(AuditQuery::new()).await.unwrap()),
        vec!["e4"]
    );

    sqlx::query("DELETE FROM keldstone_audit_events")
        .execute(&pool)
        .await
        .expect("clear audit table");
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_query_pagination_and_retention() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_MYSQL_URL") else {
        eprintln!("skipping MySQL audit test: KELDSTONE_TEST_MYSQL_URL is not set");
        return;
    };
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to MySQL");
    setup_audit(&pool).await.expect("create audit schema");
    setup_audit(&pool)
        .await
        .expect("audit schema setup must be idempotent");
    sqlx::query("DELETE FROM keldstone_audit_events")
        .execute(&pool)
        .await
        .expect("clear audit table");

    let sink = SqlxAuditSink::new(pool.clone());
    for event in seed_events() {
        sink.record(event).await.unwrap();
    }
    assert_eq!(
        ids(sink.query(AuditQuery::new()).await.unwrap()),
        vec!["e4", "e3", "e2", "e1"]
    );
    assert_eq!(
        ids(sink
            .query(
                AuditQuery::new()
                    .with_action("auth.login")
                    .with_outcome(AuditOutcome::Denied)
            )
            .await
            .unwrap()),
        vec!["e3"]
    );
    assert_eq!(
        ids(sink
            .query(
                AuditQuery::new()
                    .with_from_timestamp(100)
                    .with_to_timestamp(300)
            )
            .await
            .unwrap()),
        vec!["e3", "e2", "e1"]
    );

    let first = sink.query(AuditQuery::new().with_limit(2)).await.unwrap();
    assert_eq!(ids(first.clone()), vec!["e4", "e3"]);
    let second = sink
        .query(
            AuditQuery::new()
                .with_limit(2)
                .with_cursor(first.next_cursor.unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(ids(second.clone()), vec!["e2", "e1"]);
    assert!(second.next_cursor.is_none());

    let report = sink
        .apply_retention(RetentionPolicy::new().older_than(200).keep_newest(1))
        .await
        .unwrap();
    assert_eq!(report.removed_by_age, 1);
    assert_eq!(report.removed_by_count, 2);
    assert_eq!(report.remaining, 1);
    assert_eq!(
        ids(sink.query(AuditQuery::new()).await.unwrap()),
        vec!["e4"]
    );

    sqlx::query("DELETE FROM keldstone_audit_events")
        .execute(&pool)
        .await
        .expect("clear audit table");
}
