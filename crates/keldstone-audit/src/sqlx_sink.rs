//! Optional generic SQLx audit sink.

use std::collections::BTreeMap;

use sqlx::{Database as SqlxDatabase, Pool, Row};

use crate::{
    AuditActor, AuditCursor, AuditError, AuditEvent, AuditFuture, AuditOrder, AuditOutcome,
    AuditPage, AuditQuery, AuditResult, AuditSink, CREATE_AUDIT_INDEXES_MYSQL_SQL,
    CREATE_AUDIT_INDEXES_SQL, CREATE_AUDIT_TABLE_SQL, RetentionPolicy, RetentionReport,
};

/// Create the audit table and additive indexes for any supported SQLx database.
pub async fn setup_audit<DB>(pool: &Pool<DB>) -> AuditResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    sqlx::query::<DB>(sqlx::AssertSqlSafe(CREATE_AUDIT_TABLE_SQL))
        .execute(pool)
        .await
        .map_err(|_| AuditError::new("audit schema setup failed"))?;
    setup_audit_indexes(pool).await
}

/// Add the additive query/retention indexes to an existing audit table.
///
/// Existing 1.0 audit tables need no schema-version change. Calling this helper
/// (or `setup_audit`) is safe on an already-indexed table: SQLite and
/// PostgreSQL use `CREATE INDEX IF NOT EXISTS`, and MySQL duplicate-index
/// errors are treated as success.
pub async fn setup_audit_indexes<DB>(pool: &Pool<DB>) -> AuditResult<()>
where
    DB: SqlxDatabase + Send,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    let (statements, mysql) = if DB::NAME == "MySQL" {
        (CREATE_AUDIT_INDEXES_MYSQL_SQL, true)
    } else {
        (CREATE_AUDIT_INDEXES_SQL, false)
    };
    for statement in statements {
        if let Err(error) = sqlx::query::<DB>(sqlx::AssertSqlSafe(*statement))
            .execute(pool)
            .await
        {
            if mysql && is_duplicate_mysql_index(&error) {
                continue;
            }
            return Err(AuditError::new("audit schema setup failed"));
        }
    }
    Ok(())
}

/// Create the audit table and indexes on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_audit_sqlite(pool: &sqlx::SqlitePool) -> AuditResult<()> {
    setup_audit(pool).await
}

/// Add the audit indexes on SQLite.
#[cfg(feature = "sqlite")]
pub async fn setup_audit_indexes_sqlite(pool: &sqlx::SqlitePool) -> AuditResult<()> {
    setup_audit_indexes(pool).await
}

/// Create the audit table and indexes on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_audit_postgres(pool: &sqlx::PgPool) -> AuditResult<()> {
    setup_audit(pool).await
}

/// Add the audit indexes on PostgreSQL.
#[cfg(feature = "postgres")]
pub async fn setup_audit_indexes_postgres(pool: &sqlx::PgPool) -> AuditResult<()> {
    setup_audit_indexes(pool).await
}

/// Create the audit table and indexes on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_audit_mysql(pool: &sqlx::MySqlPool) -> AuditResult<()> {
    setup_audit(pool).await
}

/// Add the audit indexes on MySQL.
#[cfg(feature = "mysql")]
pub async fn setup_audit_indexes_mysql(pool: &sqlx::MySqlPool) -> AuditResult<()> {
    setup_audit_indexes(pool).await
}

/// Fixed-schema SQLx audit sink.
///
/// The sink implements [`AuditSink::record`], [`AuditSink::query`], and
/// [`AuditSink::apply_retention`]. All filters, cursors, limits, and retention
/// boundaries are bound parameters against the fixed
/// `keldstone_audit_events` table.
pub struct SqlxAuditSink<DB: SqlxDatabase> {
    pool: Pool<DB>,
}

impl<DB: SqlxDatabase> Clone for SqlxAuditSink<DB> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB: SqlxDatabase> SqlxAuditSink<DB> {
    /// Wrap an application-owned SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Borrow the pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }
}

fn store_error(_error: sqlx::Error) -> AuditError {
    AuditError::new("audit sink operation failed")
}

fn invalid_event() -> AuditError {
    AuditError::new("audit event could not be decoded")
}

fn is_duplicate_mysql_index(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database) => database.code().as_deref() == Some("1061"),
        _ => false,
    }
}

enum SqlBind {
    Text(String),
    Int(i64),
}

impl<DB> AuditSink for SqlxAuditSink<DB>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'q> Option<String>: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<<DB as SqlxDatabase>::Row>,
{
    fn record<'a>(&'a self, event: AuditEvent) -> AuditFuture<'a, ()> {
        Box::pin(async move {
            let (actor_kind, actor_id) = actor_parts(&event.actor);
            let metadata = serde_json::to_string(&event.metadata)
                .map_err(|_| AuditError::new("audit metadata could not be encoded"))?;
            let sql = super::sql_for_database::<DB>(
                "INSERT INTO keldstone_audit_events \
                 (id, timestamp, actor_kind, actor_id, action, target, outcome, request_id, metadata) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            );
            sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(event.id)
                .bind(as_i64(event.timestamp))
                .bind(actor_kind.to_owned())
                .bind(actor_id)
                .bind(event.action)
                .bind(event.target)
                .bind(event.outcome.as_str().to_owned())
                .bind(event.request_id)
                .bind(metadata)
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            Ok(())
        })
    }

    fn query<'a>(&'a self, query: AuditQuery) -> AuditFuture<'a, AuditPage> {
        Box::pin(async move {
            query.validate()?;
            let order = query.order();
            let limit = query.limit();
            let mut sql = String::from(
                "SELECT id, timestamp, actor_kind, actor_id, action, target, outcome, \
                 request_id, metadata FROM keldstone_audit_events",
            );
            let mut clauses: Vec<&'static str> = Vec::new();
            let mut binds: Vec<SqlBind> = Vec::new();

            if let Some(kind) = query.actor_kind() {
                clauses.push("actor_kind = ?");
                binds.push(SqlBind::Text(kind.as_str().to_owned()));
            }
            if let Some(actor_id) = query.actor_id() {
                clauses.push("actor_id = ?");
                binds.push(SqlBind::Text(actor_id.to_owned()));
            }
            if let Some(action) = query.action() {
                clauses.push("action = ?");
                binds.push(SqlBind::Text(action.to_owned()));
            }
            if let Some(target) = query.target() {
                clauses.push("target = ?");
                binds.push(SqlBind::Text(target.to_owned()));
            }
            if let Some(outcome) = query.outcome() {
                clauses.push("outcome = ?");
                binds.push(SqlBind::Text(outcome.as_str().to_owned()));
            }
            if let Some(request_id) = query.request_id() {
                clauses.push("request_id = ?");
                binds.push(SqlBind::Text(request_id.to_owned()));
            }
            if let Some(from) = query.from_timestamp() {
                clauses.push("timestamp >= ?");
                binds.push(SqlBind::Int(as_i64(from)));
            }
            if let Some(to) = query.to_timestamp() {
                clauses.push("timestamp <= ?");
                binds.push(SqlBind::Int(as_i64(to)));
            }
            if let Some(cursor) = query.cursor() {
                match order {
                    AuditOrder::NewestFirst => {
                        clauses.push("(timestamp < ? OR (timestamp = ? AND id < ?))");
                    }
                    AuditOrder::OldestFirst => {
                        clauses.push("(timestamp > ? OR (timestamp = ? AND id > ?))");
                    }
                }
                binds.push(SqlBind::Int(as_i64(cursor.timestamp())));
                binds.push(SqlBind::Int(as_i64(cursor.timestamp())));
                binds.push(SqlBind::Text(cursor.id().to_owned()));
            }

            if !clauses.is_empty() {
                sql.push_str(" WHERE ");
                sql.push_str(&clauses.join(" AND "));
            }
            sql.push_str(match order {
                AuditOrder::NewestFirst => " ORDER BY timestamp DESC, id DESC",
                AuditOrder::OldestFirst => " ORDER BY timestamp ASC, id ASC",
            });
            sql.push_str(" LIMIT ?");
            binds.push(SqlBind::Int(as_i64((limit as u64).saturating_add(1))));

            let sql = super::sql_for_database::<DB>(&sql);
            let mut statement = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()));
            for bind in binds {
                statement = match bind {
                    SqlBind::Text(value) => statement.bind(value),
                    SqlBind::Int(value) => statement.bind(value),
                };
            }
            let rows = statement.fetch_all(&self.pool).await.map_err(store_error)?;
            let mut events = Vec::with_capacity(rows.len());
            for row in &rows {
                events.push(event_from_row::<DB>(row)?);
            }
            let next_cursor = if events.len() > limit {
                let cursor = events
                    .get(limit - 1)
                    .map(|event| AuditCursor::new(event.timestamp, event.id.clone(), order));
                events.truncate(limit);
                cursor
            } else {
                None
            };
            Ok(AuditPage {
                events,
                next_cursor,
            })
        })
    }

    fn apply_retention<'a>(&'a self, policy: RetentionPolicy) -> AuditFuture<'a, RetentionReport> {
        Box::pin(async move {
            let mut removed_by_age = 0_u64;
            let mut removed_by_count = 0_u64;

            if let Some(older_than) = policy.older_than_timestamp() {
                let sql = super::sql_for_database::<DB>(
                    "SELECT COUNT(*) FROM keldstone_audit_events WHERE timestamp < ?",
                );
                let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(as_i64(older_than))
                    .fetch_one(&self.pool)
                    .await
                    .map_err(store_error)?;
                let count: i64 = row.try_get(0).map_err(|_| invalid_event())?;
                removed_by_age = u64::try_from(count).map_err(|_| invalid_event())?;
                let sql = super::sql_for_database::<DB>(
                    "DELETE FROM keldstone_audit_events WHERE timestamp < ?",
                );
                sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(as_i64(older_than))
                    .execute(&self.pool)
                    .await
                    .map_err(store_error)?;
            }

            if let Some(keep_newest) = policy.max_events() {
                let remaining = count_events::<DB>(&self.pool).await?;
                let keep = u64::try_from(keep_newest).unwrap_or(u64::MAX);
                if remaining > keep {
                    removed_by_count = remaining - keep;
                    if keep_newest == 0 {
                        sqlx::query::<DB>(sqlx::AssertSqlSafe(
                            "DELETE FROM keldstone_audit_events",
                        ))
                        .execute(&self.pool)
                        .await
                        .map_err(store_error)?;
                    } else {
                        let sql = super::sql_for_database::<DB>(
                            "SELECT timestamp, id FROM keldstone_audit_events \
                             ORDER BY timestamp DESC, id DESC LIMIT 1 OFFSET ?",
                        );
                        let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                            .bind(as_i64((keep_newest - 1) as u64))
                            .fetch_optional(&self.pool)
                            .await
                            .map_err(store_error)?
                            .ok_or_else(|| {
                                AuditError::new("audit retention boundary unavailable")
                            })?;
                        let boundary_timestamp: i64 =
                            row.try_get(0).map_err(|_| invalid_event())?;
                        let boundary_id: String = row.try_get(1).map_err(|_| invalid_event())?;
                        let sql = super::sql_for_database::<DB>(
                            "DELETE FROM keldstone_audit_events \
                             WHERE timestamp < ? OR (timestamp = ? AND id < ?)",
                        );
                        sqlx::query::<DB>(sqlx::AssertSqlSafe(sql.as_str()))
                            .bind(boundary_timestamp)
                            .bind(boundary_timestamp)
                            .bind(boundary_id)
                            .execute(&self.pool)
                            .await
                            .map_err(store_error)?;
                    }
                }
            }

            let remaining = count_events::<DB>(&self.pool).await?;
            Ok(RetentionReport {
                removed: removed_by_age + removed_by_count,
                removed_by_age,
                removed_by_count,
                remaining,
            })
        })
    }
}

fn actor_parts(actor: &AuditActor) -> (&'static str, Option<String>) {
    match actor {
        AuditActor::User(id) => ("user", Some(id.clone())),
        AuditActor::ApiKey(id) => ("api_key", Some(id.clone())),
        AuditActor::Subject(id) => ("subject", Some(id.clone())),
        AuditActor::System => ("system", None),
        AuditActor::Anonymous => ("anonymous", None),
    }
}

fn event_from_row<DB: SqlxDatabase>(row: &DB::Row) -> AuditResult<AuditEvent>
where
    for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    for<'r> Option<String>: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<DB::Row>,
{
    let id: String = row.try_get(0).map_err(|_| invalid_event())?;
    let timestamp: i64 = row.try_get(1).map_err(|_| invalid_event())?;
    let timestamp = u64::try_from(timestamp).map_err(|_| invalid_event())?;
    let actor_kind: String = row.try_get(2).map_err(|_| invalid_event())?;
    let actor_id: Option<String> = row.try_get(3).map_err(|_| invalid_event())?;
    let action: String = row.try_get(4).map_err(|_| invalid_event())?;
    let target: Option<String> = row.try_get(5).map_err(|_| invalid_event())?;
    let outcome: String = row.try_get(6).map_err(|_| invalid_event())?;
    let request_id: Option<String> = row.try_get(7).map_err(|_| invalid_event())?;
    let metadata: String = row.try_get(8).map_err(|_| invalid_event())?;
    let actor = parse_actor(&actor_kind, actor_id)?;
    let outcome = outcome
        .parse::<AuditOutcome>()
        .map_err(|_| invalid_event())?;
    let metadata =
        serde_json::from_str::<BTreeMap<String, String>>(&metadata).map_err(|_| invalid_event())?;
    Ok(AuditEvent {
        id,
        timestamp,
        actor,
        action,
        target,
        outcome,
        request_id,
        metadata,
    })
}

fn parse_actor(kind: &str, id: Option<String>) -> AuditResult<AuditActor> {
    match kind {
        "user" => id.map(AuditActor::User),
        "api_key" => id.map(AuditActor::ApiKey),
        "subject" => id.map(AuditActor::Subject),
        "system" => Some(AuditActor::System),
        "anonymous" => Some(AuditActor::Anonymous),
        _ => None,
    }
    .ok_or_else(invalid_event)
}

async fn count_events<DB>(pool: &Pool<DB>) -> AuditResult<u64>
where
    DB: SqlxDatabase + Send + Sync + 'static,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
    usize: sqlx::ColumnIndex<DB::Row>,
{
    let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(
        "SELECT COUNT(*) FROM keldstone_audit_events",
    ))
    .fetch_one(pool)
    .await
    .map_err(store_error)?;
    let count: i64 = row.try_get(0).map_err(|_| invalid_event())?;
    u64::try_from(count).map_err(|_| invalid_event())
}

fn as_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;

    #[cfg(feature = "sqlite")]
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

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_sink_persists_events() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        setup_audit_sqlite(&pool).await.unwrap();
        let sink = SqlxAuditSink::new(pool.clone());
        sink.record(
            AuditEvent::new(
                AuditActor::User("u1".into()),
                "auth.login",
                AuditOutcome::Success,
            )
            .with_request_id("req-1"),
        )
        .await
        .unwrap();
        let count: i64 = sqlx::query("SELECT COUNT(*) AS count FROM keldstone_audit_events")
            .fetch_one(&pool)
            .await
            .unwrap()
            .try_get("count")
            .unwrap();
        assert_eq!(count, 1);
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_round_trips_event_fields() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        setup_audit_sqlite(&pool).await.unwrap();
        let sink = SqlxAuditSink::new(pool);
        let stored = event(
            "event-1",
            123,
            AuditActor::ApiKey("key-1".into()),
            "api_key.revoke",
            AuditOutcome::Denied,
        )
        .with_target("target-1")
        .with_request_id("request-1")
        .with_metadata("organization", "org-1");
        sink.record(stored.clone()).await.unwrap();
        let page = sink.query(AuditQuery::new()).await.unwrap();
        assert_eq!(page.events, vec![stored]);
        assert!(page.next_cursor.is_none());
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_filters_and_orders_events() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        setup_audit_sqlite(&pool).await.unwrap();
        let sink = SqlxAuditSink::new(pool);
        let events = vec![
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
                AuditActor::User("u1".into()),
                "auth.logout",
                AuditOutcome::Success,
            )
            .with_target("acct-1")
            .with_request_id("r2"),
            event(
                "e3",
                300,
                AuditActor::ApiKey("k1".into()),
                "api_key.revoke",
                AuditOutcome::Success,
            )
            .with_target("acct-2")
            .with_request_id("r3"),
            event(
                "e4",
                400,
                AuditActor::Anonymous,
                "auth.login",
                AuditOutcome::Denied,
            )
            .with_request_id("r4"),
            event(
                "e5",
                500,
                AuditActor::User("u2".into()),
                "user.update",
                AuditOutcome::Failure,
            )
            .with_target("acct-1")
            .with_request_id("r1"),
        ];
        for stored in events {
            sink.record(stored).await.unwrap();
        }

        let ids = |page: AuditPage| {
            page.events
                .into_iter()
                .map(|event| event.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(sink.query(AuditQuery::new()).await.unwrap()),
            vec!["e5", "e4", "e3", "e2", "e1"]
        );
        assert_eq!(
            ids(sink
                .query(AuditQuery::new().with_actor_kind(crate::AuditActorKind::User))
                .await
                .unwrap()),
            vec!["e5", "e2", "e1"]
        );
        assert_eq!(
            ids(sink
                .query(AuditQuery::new().with_actor_id("u1"))
                .await
                .unwrap()),
            vec!["e2", "e1"]
        );
        assert_eq!(
            ids(sink
                .query(AuditQuery::new().with_action("auth.login"))
                .await
                .unwrap()),
            vec!["e4", "e1"]
        );
        assert_eq!(
            ids(sink
                .query(AuditQuery::new().with_target("acct-1"))
                .await
                .unwrap()),
            vec!["e5", "e2", "e1"]
        );
        assert_eq!(
            ids(sink
                .query(AuditQuery::new().with_outcome(AuditOutcome::Denied))
                .await
                .unwrap()),
            vec!["e4"]
        );
        assert_eq!(
            ids(sink
                .query(AuditQuery::new().with_request_id("r1"))
                .await
                .unwrap()),
            vec!["e5", "e1"]
        );
        assert_eq!(
            ids(sink
                .query(
                    AuditQuery::new()
                        .with_from_timestamp(200)
                        .with_to_timestamp(400)
                )
                .await
                .unwrap()),
            vec!["e4", "e3", "e2"]
        );
        assert_eq!(
            ids(sink
                .query(
                    AuditQuery::new()
                        .with_order(AuditOrder::OldestFirst)
                        .with_limit(2)
                )
                .await
                .unwrap()),
            vec!["e1", "e2"]
        );
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_paginates_with_cursors() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        setup_audit_sqlite(&pool).await.unwrap();
        let sink = SqlxAuditSink::new(pool);
        for (id, timestamp) in [
            ("e1", 100),
            ("e2", 200),
            ("e3", 300),
            ("e4", 400),
            ("e5", 500),
        ] {
            sink.record(event(
                id,
                timestamp,
                AuditActor::System,
                "system.task",
                AuditOutcome::Success,
            ))
            .await
            .unwrap();
        }

        let first = sink.query(AuditQuery::new().with_limit(2)).await.unwrap();
        assert_eq!(
            first
                .events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>(),
            vec!["e5", "e4"]
        );
        let cursor = first.next_cursor.clone().unwrap();
        let second = sink
            .query(AuditQuery::new().with_limit(2).with_cursor(cursor))
            .await
            .unwrap();
        assert_eq!(
            second
                .events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>(),
            vec!["e3", "e2"]
        );
        let cursor = second.next_cursor.clone().unwrap();
        let third = sink
            .query(AuditQuery::new().with_limit(2).with_cursor(cursor))
            .await
            .unwrap();
        assert_eq!(
            third
                .events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>(),
            vec!["e1"]
        );
        assert!(third.next_cursor.is_none());

        let mismatch = sink
            .query(
                AuditQuery::new()
                    .with_order(AuditOrder::OldestFirst)
                    .with_cursor(first.next_cursor.unwrap()),
            )
            .await;
        assert_eq!(
            mismatch.unwrap_err(),
            AuditError::new("audit cursor does not match query order")
        );
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_orders_timestamp_ties_by_event_id() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        setup_audit_sqlite(&pool).await.unwrap();
        let sink = SqlxAuditSink::new(pool);
        for id in ["a", "b", "c"] {
            sink.record(event(
                id,
                100,
                AuditActor::System,
                "system.task",
                AuditOutcome::Success,
            ))
            .await
            .unwrap();
        }
        let first = sink.query(AuditQuery::new().with_limit(1)).await.unwrap();
        assert_eq!(
            first
                .events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c"]
        );
        let second = sink
            .query(
                AuditQuery::new()
                    .with_order(AuditOrder::OldestFirst)
                    .with_limit(1),
            )
            .await
            .unwrap();
        assert_eq!(
            second
                .events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
        let third = sink
            .query(
                AuditQuery::new()
                    .with_order(AuditOrder::OldestFirst)
                    .with_limit(1)
                    .with_cursor(second.next_cursor.unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(
            third
                .events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b"]
        );
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_retention_handles_age_and_count_boundaries() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        setup_audit_sqlite(&pool).await.unwrap();
        let sink = SqlxAuditSink::new(pool);
        for (id, timestamp) in [("e1", 100), ("e2", 200), ("e3", 300), ("e4", 300)] {
            sink.record(event(
                id,
                timestamp,
                AuditActor::System,
                "system.task",
                AuditOutcome::Success,
            ))
            .await
            .unwrap();
        }

        let report = sink
            .apply_retention(RetentionPolicy::new().older_than(200).keep_newest(2))
            .await
            .unwrap();
        assert_eq!(report.removed_by_age, 1);
        assert_eq!(report.removed_by_count, 1);
        assert_eq!(report.removed, 2);
        assert_eq!(report.remaining, 2);
        let remaining = sink.query(AuditQuery::new()).await.unwrap();
        assert_eq!(
            remaining
                .events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>(),
            vec!["e4", "e3"]
        );

        let report = sink
            .apply_retention(RetentionPolicy::new().older_than(300))
            .await
            .unwrap();
        assert_eq!(report.removed, 0);
        assert_eq!(report.remaining, 2);
        let report = sink
            .apply_retention(RetentionPolicy::new().keep_newest(0))
            .await
            .unwrap();
        assert_eq!(report.removed, 2);
        assert_eq!(report.remaining, 0);
        assert!(sink.query(AuditQuery::new()).await.unwrap().is_empty());
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_setup_helpers_are_idempotent() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        setup_audit_sqlite(&pool).await.unwrap();
        setup_audit_sqlite(&pool).await.unwrap();
        setup_audit_indexes_sqlite(&pool).await.unwrap();
        let indexes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master \
             WHERE type = 'index' AND name LIKE 'keldstone_audit_events_%_idx'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(indexes, 4);
    }
}
