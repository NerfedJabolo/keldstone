use keldstone::http::StatusCode;
use keldstone::testing::TestClient;
use keldstone_jobs::{JobClient, Worker};
use keldstone_mail::{Mailer, MemoryTransport};
use keldstone_sqlx::Database;
use serde_json::{Value, json};
use sqlx::sqlite::SqlitePoolOptions;

use bookmarks::digest::{BookmarkDigestJob, register_bookmark_jobs};

async fn setup() -> (TestClient<bookmarks::AppState>, sqlx::SqlitePool) {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("connect sqlite");
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("run migrations");
    keldstone_auth_sqlx::setup_sqlite(&pool)
        .await
        .expect("create auth tables");
    keldstone_jobs::setup_sqlite(&pool)
        .await
        .expect("create jobs tables");
    let client = bookmarks::app(Database::new(pool.clone()))
        .test_client()
        .with_cookie_jar();
    (client, pool)
}

async fn register_and_login(client: &TestClient<bookmarks::AppState>) {
    let response = client
        .post("/auth/register")
        .json(&json!({
            "email": "alice@example.com",
            "password": "correct-horse-battery-staple"
        }))
        .expect("register json")
        .send()
        .await
        .expect("register");
    assert_eq!(response.status(), StatusCode::OK);

    let response = client
        .post("/auth/login")
        .json(&json!({
            "email": "alice@example.com",
            "password": "correct-horse-battery-staple"
        }))
        .expect("login json")
        .send()
        .await
        .expect("login");
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn signed_in_users_manage_only_their_own_bookmarks() {
    let (client, _pool) = setup().await;

    let response = client
        .get("/api/bookmarks")
        .send()
        .await
        .expect("unauthenticated list");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    register_and_login(&client).await;

    let response = client
        .post("/api/bookmarks")
        .json(&json!({
            "url": "https://www.rust-lang.org/learn",
            "title": "Rust"
        }))
        .expect("create json")
        .send()
        .await
        .expect("create bookmark");
    assert_eq!(response.status(), StatusCode::OK);
    let created: Value = response.json().expect("created json");
    let id = created["id"].as_u64().expect("bookmark id");
    assert_eq!(created["title"], "Rust");

    let response = client
        .post("/api/bookmarks")
        .json(&json!({"url": "https://example.com", "title": "   "}))
        .expect("invalid body")
        .send()
        .await
        .expect("reject invalid title");
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let response = client
        .get("/api/bookmarks")
        .send()
        .await
        .expect("list bookmarks");
    assert_eq!(response.status(), StatusCode::OK);
    let listed: Value = response.json().expect("listed json");
    assert_eq!(listed[0]["title"], "Rust");

    let response = client
        .post("/api/bookmarks/digest")
        .send()
        .await
        .expect("queue digest");
    assert_eq!(response.status(), StatusCode::OK);
    let queued: Value = response.json().expect("digest json");
    assert!(!queued["job_id"].as_str().unwrap_or_default().is_empty());

    let response = client
        .delete(&format!("/api/bookmarks/{id}"))
        .send()
        .await
        .expect("delete bookmark");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = client
        .get("/api/bookmarks")
        .send()
        .await
        .expect("list after delete");
    let listed: Value = response.json().expect("listed json");
    assert_eq!(listed.as_array().map(Vec::len), Some(0));
}

#[tokio::test]
async fn digest_job_sends_a_captured_email() {
    let jobs = JobClient::memory();
    let transport = MemoryTransport::new();
    let mailer = Mailer::new(transport.clone()).with_default_from("no-reply@example.com");
    let worker = register_bookmark_jobs(Worker::new(jobs.clone(), mailer));

    jobs.enqueue(BookmarkDigestJob {
        email: "alice@example.com".to_owned(),
        count: 3,
    })
    .await
    .expect("enqueue digest");
    assert!(worker.run_once().await.expect("run digest"));

    let sent = transport.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].subject, "Your bookmarks digest");
    assert_eq!(sent[0].to[0].email, "alice@example.com");
    assert_eq!(
        sent[0].text.as_deref(),
        Some("You have 3 saved bookmark(s).")
    );
}
