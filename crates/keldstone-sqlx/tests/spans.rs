//! Query-span behavior and field-safety tests.
//!
//! These tests install a small in-process tracing subscriber instead of adding
//! a test dependency. It records spans and events for the query-span target so
//! assertions see exactly what this crate emits; SQLx's own statement-logging
//! target is deliberately filtered out.

#![cfg(feature = "spans")]

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use keldstone_sqlx::{
    QueryOutcome, QuerySpan, RowCountClass, SQLX_QUERY_SPAN_NAME, SQLX_QUERY_SPAN_TARGET,
    SqlxErrorClass, trace_query,
};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

#[derive(Debug, Clone, PartialEq)]
enum CapturedValue {
    Str(String),
    U64(u64),
    F64(f64),
    Bool(bool),
    Debug(String),
}

#[derive(Debug, Clone)]
struct CapturedSpan {
    name: String,
    target: String,
    fields: HashMap<String, CapturedValue>,
}

#[derive(Debug, Clone)]
struct CapturedEvent {
    target: String,
    fields: HashMap<String, CapturedValue>,
}

impl CapturedEvent {
    fn describe(&self) -> String {
        format!("{} {:?}", self.target, self.fields)
    }
}

#[derive(Default)]
struct CaptureInner {
    next_id: AtomicU64,
    spans: Mutex<HashMap<u64, CapturedSpan>>,
    events: Mutex<Vec<CapturedEvent>>,
    enters: AtomicU64,
}

#[derive(Clone, Default)]
struct Capture {
    inner: Arc<CaptureInner>,
}

#[derive(Default)]
struct FieldVisitor {
    fields: HashMap<String, CapturedValue>,
}

impl Visit for FieldVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.fields.insert(
            field.name().to_owned(),
            CapturedValue::Str(value.to_owned()),
        );
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.fields
            .insert(field.name().to_owned(), CapturedValue::U64(value));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.fields
            .insert(field.name().to_owned(), CapturedValue::F64(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.fields
            .insert(field.name().to_owned(), CapturedValue::Bool(value));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.fields.insert(
            field.name().to_owned(),
            CapturedValue::Debug(format!("{value:?}")),
        );
    }
}

impl Capture {
    fn new() -> Self {
        Self::default()
    }

    fn spans(&self) -> Vec<CapturedSpan> {
        self.inner
            .spans
            .lock()
            .expect("capture span mutex")
            .values()
            .cloned()
            .collect()
    }

    fn events(&self) -> Vec<CapturedEvent> {
        self.inner
            .events
            .lock()
            .expect("capture event mutex")
            .clone()
    }

    fn enters(&self) -> u64 {
        self.inner.enters.load(Ordering::Relaxed)
    }
}

impl Subscriber for Capture {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target() == SQLX_QUERY_SPAN_TARGET
    }

    fn new_span(&self, attributes: &Attributes<'_>) -> Id {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let metadata = attributes.metadata();
        let mut visitor = FieldVisitor::default();
        attributes.record(&mut visitor);
        self.inner.spans.lock().expect("capture span mutex").insert(
            id,
            CapturedSpan {
                name: metadata.name().to_owned(),
                target: metadata.target().to_owned(),
                fields: visitor.fields,
            },
        );
        Id::from_u64(id)
    }

    fn record(&self, span: &Id, values: &Record<'_>) {
        let mut visitor = FieldVisitor::default();
        values.record(&mut visitor);
        if let Some(captured) = self
            .inner
            .spans
            .lock()
            .expect("capture span mutex")
            .get_mut(&span.into_u64())
        {
            captured.fields.extend(visitor.fields);
        }
    }

    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut visitor = FieldVisitor::default();
        event.record(&mut visitor);
        self.inner
            .events
            .lock()
            .expect("capture event mutex")
            .push(CapturedEvent {
                target: event.metadata().target().to_owned(),
                fields: visitor.fields,
            });
    }

    fn enter(&self, _span: &Id) {
        self.inner.enters.fetch_add(1, Ordering::Relaxed);
    }

    fn exit(&self, _span: &Id) {}
}

fn string_field<'a>(span: &'a CapturedSpan, field: &str) -> &'a str {
    match span.fields.get(field) {
        Some(CapturedValue::Str(value)) => value,
        other => panic!("expected string field {field:?}, got {other:?}"),
    }
}

fn captured_for<'a>(spans: &'a [CapturedSpan], operation: &str) -> &'a CapturedSpan {
    let mut matches = spans
        .iter()
        .filter(|span| string_field(span, "operation") == operation);
    let span = matches
        .next()
        .unwrap_or_else(|| panic!("no captured span for operation {operation:?}"));
    assert!(
        matches.next().is_none(),
        "multiple captured spans for operation {operation:?}"
    );
    span
}

fn duration_ms(span: &CapturedSpan) -> f64 {
    match span.fields.get("duration_ms") {
        Some(CapturedValue::F64(value)) => *value,
        other => panic!("expected f64 duration_ms, got {other:?}"),
    }
}

fn assert_no_events(capture: &Capture) {
    let events = capture.events();
    assert!(
        events.is_empty(),
        "unexpected events: {:?}",
        events
            .iter()
            .map(CapturedEvent::describe)
            .collect::<Vec<_>>()
    );
}

#[test]
fn guard_records_safe_low_cardinality_fields() {
    let capture = Capture::new();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let mut span = QuerySpan::start("list_widgets", "widgets").with_db_system("sqlite");
    span.record_rows(3);
    span.mark_ok();
    drop(span);

    let spans = capture.spans();
    assert_eq!(spans.len(), 1, "captured {spans:?}");
    let span = &spans[0];
    assert_eq!(span.name, SQLX_QUERY_SPAN_NAME);
    assert_eq!(span.target, SQLX_QUERY_SPAN_TARGET);
    assert_eq!(string_field(span, "operation"), "list_widgets");
    assert_eq!(string_field(span, "target"), "widgets");
    assert_eq!(string_field(span, "db_system"), "sqlite");
    assert_eq!(string_field(span, "row_count_class"), "few");
    assert_eq!(string_field(span, "outcome"), QueryOutcome::Ok.as_str());
    assert!(!span.fields.contains_key("error_class"));
    let duration = duration_ms(span);
    assert!(
        duration.is_finite() && duration >= 0.0,
        "unexpected duration {duration:?}"
    );
    assert_eq!(capture.enters(), 0, "the guard must not enter its span");
    assert_no_events(&capture);
}

#[test]
fn errors_and_abandoned_guards_are_classified_safely() {
    let capture = Capture::new();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let mut failed = QuerySpan::start("load_widget", "widgets");
    failed.record_error(&sqlx::Error::RowNotFound);
    drop(failed);

    let abandoned = QuerySpan::start("cancelled_widget", "widgets");
    drop(abandoned);

    let spans = capture.spans();
    let failed = captured_for(&spans, "load_widget");
    assert_eq!(
        string_field(failed, "error_class"),
        SqlxErrorClass::RowNotFound.as_str()
    );
    assert_eq!(
        string_field(failed, "outcome"),
        QueryOutcome::Error.as_str()
    );
    let abandoned = captured_for(&spans, "cancelled_widget");
    assert_eq!(
        string_field(abandoned, "outcome"),
        QueryOutcome::Cancelled.as_str()
    );
    assert!(!abandoned.fields.contains_key("error_class"));
    assert_no_events(&capture);
}

#[test]
fn row_count_classes_are_low_cardinality_buckets() {
    let capture = Capture::new();
    let _guard = tracing::subscriber::set_default(capture.clone());

    for (operation, rows, expected) in [
        ("rows_zero", 0_u64, RowCountClass::Zero),
        ("rows_one", 1, RowCountClass::One),
        ("rows_two", 2, RowCountClass::Few),
        ("rows_ten", 10, RowCountClass::Few),
        ("rows_eleven", 11, RowCountClass::Many),
        ("rows_max", u64::MAX, RowCountClass::Many),
    ] {
        let mut span = QuerySpan::start(operation, "widgets");
        span.record_rows(rows);
        drop(span);
        let spans = capture.spans();
        let captured = captured_for(&spans, operation);
        assert_eq!(string_field(captured, "row_count_class"), expected.as_str());
    }
}

#[cfg(feature = "sqlite")]
async fn sqlite_pool() -> sqlx::SqlitePool {
    sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("connect to in-memory SQLite")
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn trace_query_records_only_safe_fields() {
    const SQL_LITERAL_SECRET: &str = "keldstone-secret-sql-literal";
    const BOUND_PARAMETER_SECRET: &str = "keldstone-secret-bound-parameter";

    let capture = Capture::new();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let pool = sqlite_pool().await;
    let value: String = trace_query(
        QuerySpan::for_database::<sqlx::Sqlite>("read_widget", "widgets"),
        sqlx::query_scalar("SELECT ?1 || 'keldstone-secret-sql-literal'")
            .bind(BOUND_PARAMETER_SECRET)
            .fetch_one(&pool),
        |_| 1,
    )
    .await
    .expect("run traced query");
    assert_eq!(
        value,
        format!("{BOUND_PARAMETER_SECRET}{SQL_LITERAL_SECRET}")
    );
    pool.close().await;

    let spans = capture.spans();
    assert_eq!(spans.len(), 1, "captured {spans:?}");
    let span = &spans[0];
    assert_eq!(
        string_field(span, "operation"),
        "read_widget",
        "the SQL text or bound parameter must not become the operation"
    );
    assert_eq!(string_field(span, "target"), "widgets");
    assert_eq!(
        string_field(span, "db_system"),
        <sqlx::Sqlite as sqlx::Database>::NAME
    );
    assert_eq!(string_field(span, "row_count_class"), "one");
    assert_eq!(string_field(span, "outcome"), QueryOutcome::Ok.as_str());
    assert!(duration_ms(span) >= 0.0);
    assert!(!span.fields.contains_key("error_class"));
    assert!(
        capture.enters() > 0,
        "trace_query should instrument the wrapped future"
    );

    let rendered = format!("{spans:?}");
    assert!(!rendered.contains("SELECT"), "SQL text leaked: {rendered}");
    assert!(
        !rendered.contains(SQL_LITERAL_SECRET),
        "SQL literal secret leaked: {rendered}"
    );
    assert!(
        !rendered.contains(BOUND_PARAMETER_SECRET),
        "bound parameter leaked: {rendered}"
    );
    assert_no_events(&capture);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn trace_query_classifies_sqlx_errors_without_sql_details() {
    let capture = Capture::new();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let pool = sqlite_pool().await;

    let result: Result<i64, sqlx::Error> = trace_query(
        QuerySpan::for_database::<sqlx::Sqlite>("read_missing_widget", "missing_widgets"),
        sqlx::query_scalar("SELECT value FROM keldstone_absent_widgets").fetch_one(&pool),
        |_| 1,
    )
    .await;
    assert!(matches!(result, Err(sqlx::Error::Database(_))));
    pool.close().await;

    let spans = capture.spans();
    assert_eq!(spans.len(), 1, "captured {spans:?}");
    let span = &spans[0];
    assert_eq!(
        string_field(span, "error_class"),
        SqlxErrorClass::Database.as_str()
    );
    assert_eq!(string_field(span, "outcome"), QueryOutcome::Error.as_str());
    assert!(!span.fields.contains_key("row_count_class"));
    let rendered = format!("{spans:?}");
    assert!(!rendered.contains("SELECT"), "SQL text leaked: {rendered}");
    assert!(
        !rendered.contains("keldstone_absent_widgets"),
        "table name leaked: {rendered}"
    );
}

#[cfg(feature = "postgres")]
#[test]
fn postgres_query_span_compiles() {
    let span = QuerySpan::for_database::<sqlx::Postgres>("select_widget", "widgets");
    drop(span);
}

#[cfg(feature = "mysql")]
#[test]
fn mysql_query_span_compiles() {
    let span = QuerySpan::for_database::<sqlx::MySql>("select_widget", "widgets");
    drop(span);
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_query_span_compiles() {
    let span = QuerySpan::for_database::<sqlx::Sqlite>("select_widget", "widgets");
    drop(span);
}
