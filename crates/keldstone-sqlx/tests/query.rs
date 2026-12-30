#![cfg(feature = "sqlite")]

use keldstone_sqlx::{FilterField, FilterOperator, FilterPolicy, SortField, SortPolicy};
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{QueryBuilder, Sqlite};

#[tokio::test]
async fn allowlisted_filter_and_sort_execute_with_bound_values() {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE things (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            status TEXT NOT NULL,
            score INTEGER NOT NULL
        )",
    )
    .execute(&pool)
    .await
    .unwrap();
    for (id, name, status, score) in [
        (1, "alpha", "active", 10),
        (2, "beta", "active", 30),
        (3, "gamma", "archived", 20),
    ] {
        sqlx::query("INSERT INTO things (id, name, status, score) VALUES (?, ?, ?, ?)")
            .bind(id)
            .bind(name)
            .bind(status)
            .bind(score)
            .execute(&pool)
            .await
            .unwrap();
    }

    let filters = FilterPolicy::new([
        FilterField::new("status", "status"),
        FilterField::with_operators("score", "score", &[FilterOperator::Gte, FilterOperator::Lt]),
    ]);
    let filter = filters
        .parse([("status", "active"), ("score[gte]", "20")])
        .unwrap();
    let sort_policy = SortPolicy::new([
        SortField::new("name", "name"),
        SortField::new("score", "score"),
    ]);
    let sort = sort_policy.parse_raw(Some("-score"), None).unwrap();
    let mut builder = QueryBuilder::<Sqlite>::new("SELECT name FROM things");
    filter.apply(&mut builder);
    sort.apply(&mut builder);
    let names: Vec<String> = builder.build_query_scalar().fetch_all(&pool).await.unwrap();
    assert_eq!(names, ["beta"]);
}
