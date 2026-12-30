//! PostgreSQL and Redis consumer checks.
//!
//! The tests skip cleanly when `KELDSTONE_TEST_POSTGRES_URL` or
//! `KELDSTONE_REDIS_URL` is not set. With a URL set, connection or assertion
//! failures are real failures.

use std::time::{Duration, SystemTime};

use bytes::Bytes;
use keldstone::http::{HeaderMap, StatusCode};
use keldstone::testing::TestClient;
use keldstone::{
    IdempotencyClaim, IdempotencyResponse, IdempotencyStore, RateLimitStore, SessionRecord,
    SessionStore,
};
use keldstone_audit::{AuditActor, AuditEvent, AuditOutcome, AuditQuery};
use keldstone_auth_session::AuthService;
use keldstone_auth_sqlx::SqlxAuthStore;
use keldstone_jobs::{Job, JobClient, JobStatus, JobSummary, Worker};
use keldstone_orgs::{OrgService, SqlxOrgStore};
use keldstone_redis::{RedisIdempotencyStore, RedisRateLimitStore, RedisSessionStore};
use keldstone_webhooks::{DeliveryFilter, WebhookEvent};
use pg_redis_consumer::{build_app, services, setup_postgres};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

static POSTGRES_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Serialize, Deserialize)]
struct PingJob {
    value: u32,
}

impl Job for PingJob {
    const NAME: &'static str = "pg_redis_consumer_ping";
}

fn postgres_url() -> Option<String> {
    std::env::var("KELDSTONE_TEST_POSTGRES_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
}

fn redis_url() -> Option<String> {
    std::env::var("KELDSTONE_REDIS_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
}

fn session_record(user: &str) -> SessionRecord {
    SessionRecord {
        data: serde_json::from_value(json!({ "user": user })).expect("session data"),
        expires_at: SystemTime::now() + Duration::from_secs(60),
    }
}

#[tokio::test]
async fn postgres_fixed_schema_stores_round_trip() {
    let _guard = POSTGRES_TEST_LOCK.lock().await;
    let Some(url) = postgres_url() else {
        eprintln!("skipping PostgreSQL consumer test: KELDSTONE_TEST_POSTGRES_URL is not set");
        return;
    };

    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to PostgreSQL");
    setup_postgres(&pool)
        .await
        .expect("create PostgreSQL schema");

    let (sessions, jobs, webhooks, audit) = services(pool.clone()).await.expect("build services");

    let session_id = format!("pg-session-{}", Uuid::new_v4());
    sessions
        .save(&session_id, session_record("postgres"))
        .await
        .expect("save PostgreSQL session");
    let loaded = sessions
        .load(&session_id)
        .await
        .expect("load PostgreSQL session")
        .expect("saved session");
    assert_eq!(loaded.data["user"], "postgres");
    sessions
        .delete(&session_id)
        .await
        .expect("delete PostgreSQL session");
    assert!(
        sessions
            .load(&session_id)
            .await
            .expect("load deleted")
            .is_none()
    );

    let email = format!("pg-{}@consumer.test", Uuid::new_v4());
    let auth = AuthService::new(SqlxAuthStore::new(pool.clone()));
    let user = auth
        .register(&email, "correct-horse-battery-staple")
        .await
        .expect("register PostgreSQL user");
    let logged_in = auth
        .login(&email, "correct-horse-battery-staple")
        .await
        .expect("login PostgreSQL user");
    assert_eq!(logged_in.id, user.id);

    let orgs = OrgService::new(SqlxOrgStore::new(pool.clone()));
    let org = orgs
        .create_organization(&user.id, "PostgreSQL Org")
        .await
        .expect("create PostgreSQL organization");
    let organizations = orgs
        .list_organizations(&user.id)
        .await
        .expect("list PostgreSQL organizations");
    assert!(organizations.iter().any(|entry| entry.id == org.id));

    let worker =
        Worker::new(jobs.clone(), ()).register::<PingJob, _, _>(|_context, _job| async { Ok(()) });
    let job_id = jobs
        .enqueue(PingJob { value: 7 })
        .await
        .expect("enqueue PostgreSQL job");
    assert!(worker.run_once().await.expect("run PostgreSQL job"));
    let summary: JobSummary = jobs
        .get(&job_id)
        .await
        .expect("load PostgreSQL job")
        .expect("job record");
    assert_eq!(summary.status, JobStatus::Completed);

    let owner_id = format!("owner-{}", Uuid::new_v4());
    let endpoint = webhooks
        .create_endpoint(keldstone_webhooks::NewWebhookEndpoint::new(
            &owner_id,
            "https://example.test/hooks/pg",
            ["pg.consumer.test"],
        ))
        .await
        .expect("create PostgreSQL webhook endpoint");
    let deliveries = webhooks
        .dispatch(WebhookEvent::new(
            &owner_id,
            "pg.consumer.test",
            json!({ "value": 7 }),
        ))
        .await
        .expect("dispatch PostgreSQL webhook");
    assert_eq!(deliveries.len(), 1);
    let listed = webhooks
        .deliveries(
            DeliveryFilter::default()
                .endpoint(endpoint.endpoint.id)
                .limit(10),
        )
        .await
        .expect("list PostgreSQL deliveries");
    assert_eq!(listed.len(), 1);

    audit
        .record(AuditEvent::new(
            AuditActor::User(user.id),
            "pg_redis.consumer.test",
            AuditOutcome::Success,
        ))
        .await;
    let page = audit
        .query(AuditQuery::new().with_action("pg_redis.consumer.test"))
        .await
        .expect("query PostgreSQL audit log");
    assert!(!page.is_empty());
}

#[tokio::test]
async fn redis_stores_and_redis_jobs_round_trip() {
    let Some(url) = redis_url() else {
        eprintln!("skipping Redis consumer test: KELDSTONE_REDIS_URL is not set");
        return;
    };
    let prefix = format!("consumer-{}", Uuid::new_v4());

    let sessions = RedisSessionStore::connect(&url)
        .await
        .expect("connect Redis session store")
        .prefix(&prefix);
    let session_id = format!("redis-session-{}", Uuid::new_v4());
    sessions
        .save(&session_id, session_record("redis"))
        .await
        .expect("save Redis session");
    assert_eq!(
        sessions
            .load(&session_id)
            .await
            .expect("load Redis session")
            .expect("saved Redis session")
            .data["user"],
        "redis"
    );
    sessions
        .delete(&session_id)
        .await
        .expect("delete Redis session");

    let limits = RedisRateLimitStore::connect(&url)
        .await
        .expect("connect Redis rate-limit store")
        .prefix(&prefix);
    let key = format!("limit-{}", Uuid::new_v4());
    let first = limits
        .decide(&key, 1, Duration::from_secs(60))
        .await
        .expect("first Redis rate-limit decision");
    assert!(first.allowed);
    let second = limits
        .decide(&key, 1, Duration::from_secs(60))
        .await
        .expect("second Redis rate-limit decision");
    assert!(!second.allowed);

    let idempotency = RedisIdempotencyStore::connect(&url)
        .await
        .expect("connect Redis idempotency store")
        .prefix(&prefix);
    let idempotency_key = format!("idem-{}", Uuid::new_v4());
    let claim = idempotency
        .begin(
            &idempotency_key,
            "fingerprint",
            Duration::from_secs(60),
            Duration::from_secs(10),
        )
        .await
        .expect("claim Redis idempotency key");
    assert!(matches!(claim, IdempotencyClaim::Acquired));
    idempotency
        .complete(
            &idempotency_key,
            "fingerprint",
            IdempotencyResponse {
                status: StatusCode::CREATED,
                headers: HeaderMap::new(),
                body: Bytes::from_static(b"{}"),
            },
            Duration::from_secs(60),
        )
        .await
        .expect("complete Redis idempotency key");
    let replay = idempotency
        .begin(
            &idempotency_key,
            "fingerprint",
            Duration::from_secs(60),
            Duration::from_secs(10),
        )
        .await
        .expect("replay Redis idempotency key");
    assert!(matches!(replay, IdempotencyClaim::Completed(_)));

    let jobs = JobClient::redis_with_prefix(&url, format!("{prefix}:jobs"))
        .await
        .expect("connect Redis jobs");
    let worker =
        Worker::new(jobs.clone(), ()).register::<PingJob, _, _>(|_context, _job| async { Ok(()) });
    let job_id = jobs
        .enqueue(PingJob { value: 11 })
        .await
        .expect("enqueue Redis job");
    assert!(worker.run_once().await.expect("run Redis job"));
    let summary = jobs
        .get(&job_id)
        .await
        .expect("load Redis job")
        .expect("Redis job record");
    assert_eq!(summary.status, JobStatus::Completed);
}

#[tokio::test]
async fn postgres_redis_app_registers_sessions_and_organizations() {
    let Some(pg_url) = postgres_url() else {
        eprintln!("skipping PostgreSQL+Redis app test: KELDSTONE_TEST_POSTGRES_URL is not set");
        return;
    };
    let Some(redis_url) = redis_url() else {
        eprintln!("skipping PostgreSQL+Redis app test: KELDSTONE_REDIS_URL is not set");
        return;
    };
    let _guard = POSTGRES_TEST_LOCK.lock().await;

    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&pg_url)
        .await
        .expect("connect to PostgreSQL");
    let app = build_app(pool, &redis_url)
        .await
        .expect("build PostgreSQL+Redis app");
    let client = TestClient::new(app);

    assert_eq!(
        client
            .get("/healthz")
            .send()
            .await
            .expect("liveness")
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .get("/readyz")
            .send()
            .await
            .expect("readiness")
            .status(),
        StatusCode::OK
    );

    let email = format!("app-{}@consumer.test", Uuid::new_v4());
    let register = client
        .post("/auth/register")
        .json(&json!({ "email": email, "password": "correct-horse-battery-staple" }))
        .expect("encode register")
        .send()
        .await
        .expect("register");
    assert!(
        register.status().is_success(),
        "register failed with {}: {}",
        register.status(),
        register.text().unwrap_or_default()
    );
    let login = client
        .post("/auth/login")
        .json(&json!({ "email": email, "password": "correct-horse-battery-staple" }))
        .expect("encode login")
        .send()
        .await
        .expect("login");
    assert_eq!(login.status(), StatusCode::OK);
    let cookie = login
        .header_str("set-cookie")
        .expect("login sets a session cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .strip_prefix("pg_redis_session=")
        .expect("pg_redis_session cookie")
        .to_owned();

    let me = client
        .get("/auth/me")
        .cookie("pg_redis_session", &cookie)
        .send()
        .await
        .expect("read current user");
    assert_eq!(me.status(), StatusCode::OK);

    let org = client
        .post("/orgs")
        .cookie("pg_redis_session", &cookie)
        .json(&json!({ "name": "Redis Session Org" }))
        .expect("encode organization")
        .send()
        .await
        .expect("create organization");
    assert!(
        org.status().is_success(),
        "create organization failed with {}: {}",
        org.status(),
        org.text().unwrap_or_default()
    );

    let logout = client
        .post("/auth/logout")
        .cookie("pg_redis_session", &cookie)
        .send()
        .await
        .expect("logout");
    assert!(logout.status().is_success());
    let after_logout = client
        .get("/auth/me")
        .cookie("pg_redis_session", &cookie)
        .send()
        .await
        .expect("read current user after logout");
    assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);
}
