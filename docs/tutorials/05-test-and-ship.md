# 5. Test, inspect, and ship

**Goal:** make the completed feature reliable, verify it with deterministic
tests, and understand the checks and settings before deploying it.

## Test the authenticated flow

Create `tests/bookmarks.rs`. The test below uses an in-memory SQLite database,
the app's real auth router, a `TestClient` with a cookie jar, and the actual
bookmark handlers:

```rust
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
```

Run the tests from the generated project:

```sh
cargo test
```

From the repository root, run the reference project with:

```sh
cargo test -p bookmarks
```

The first test proves the dangerous direction too: unauthenticated access is
rejected before any handler logic runs. The second test is fully deterministic:
no SMTP, network, or wall clock is involved.

## Inspect the contract

With the app running or from the project's export binary:

```sh
keldstone routes
keldstone routes --catalog
keldstone openapi --out openapi.json
keldstone client client.ts
```

The bookmark paths should appear with their request and response schemas. Keep
the generated TypeScript client in sync with the server:

```sh
keldstone client --check client.ts
```

`keldstone client --check` is useful in CI: it fails when the committed client
would change after a contract edit. The generated client knows routes, shapes,
and statuses; session authentication still has to be attached by the calling
application (for example by sending the session cookie).

Open <http://127.0.0.1:3000/_keldstone/> in debug mode and use the route
catalog, request log, and OpenAPI export views. The panel is a local development
tool; it is not a production admin surface.

## Production checklist

Before deploying this app, make these decisions explicitly:

- **Secrets:** set `KELDSTONE_SESSION_KEY` to at least 64 bytes. The release
  build refuses the development default. Set `KELDSTONE_PUBLIC_URL` to the
  public origin used in links and cookies.
- **Session storage:** the generated starter uses an in-memory session store.
  Replace it with a shared store for multiple replicas. The SQLx and Redis
  session stores are documented in the [integrations guide](../integrations.md).
- **Database:** use a file-backed SQLite URL or a supported production backend,
  retain the migrations, and run the worker against the same database.
- **Mail:** replace `MemoryTransport` with SMTP or an HTTP provider for real
  delivery and keep the capture transport in tests. The worker already has a
  queued-mail handler wired to the same mailer.
- **Browser security:** if you add browser forms, add CSRF protection and review
  the security headers and cookie settings in the [security
  checklist](../security.md). The JSON auth routes in this API do not replace
  CSRF protection for a browser form flow.
- **Edges:** set the timeouts, request limits, trusted-proxy rules, and
  rate-limit policy appropriate for your deployment. The [deployment
  guide](../deployment.md) and [middleware ordering](../middleware-ordering.md)
  explain where they belong.
- **Operations:** keep the worker alive, expose health checks, and run
  `keldstone doctor --production` as part of the deployment checklist.

The reference project also demonstrates `keldstone doctor`, `keldstone db
migrate`, `keldstone db status`, and the Dockerfile. The compiled-in debug panel
is compiled out of release builds.

## Checkpoint

- `cargo test` passes, including the authenticated API flow and captured email.
- `keldstone openapi --out openapi.json` contains the bookmark routes.
- `keldstone client --check client.ts` succeeds after you commit a generated
  client.
- You can explain which values must be supplied by the deployment environment
  and which in-memory starter defaults must be replaced.

## What you learned

You built an authenticated, persistent, owner-scoped API with a worker-driven
side effect, then verified it at the HTTP, contract, and job layers. That is the
same shape as most production Keldstone features: typed boundary, explicit
state, typed extensions, and a small handler that composes them.

Return to the [learning path](README.md) for practice projects and related
guides.
