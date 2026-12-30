//! Epoch matrix for injectable clocks.
//!
//! Every scenario runs twice with the same `ManualClock`: once at
//! 2020-01-01T00:00:00Z and once at 2040-01-01T00:00:00Z. A surface that
//! silently reads the host wall clock passes near the Unix epoch but fails at
//! one of these epochs, either rejecting fresh state (2020) or accepting
//! expired state (2040). Scenarios inject one clock instance into both the
//! middleware and its store/worker so a disagreement on the clock source fails
//! the assertions.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use http::StatusCode;
use keldstone::cache::{ResponseCache, ResponseCacheConfig};
use keldstone::sessions::{Key, Session, SessionStore, Sessions};
use keldstone::testing::{TestClient, TestResponse};
use keldstone::{
    App, Ctx, Idempotency, IdempotencyClaim, IdempotencyConfig, IdempotencyResponse,
    IdempotencyStore, Response, Text,
};
use keldstone_cache::{Cache, CacheConfig, CacheError};
use keldstone_clock::{Clock, ManualClock};
use keldstone_http_client::UrlPolicy;
use keldstone_jobs::{Job, JobClient, JobOptions, JobStatus, Worker, setup_sqlite};
use keldstone_lease::LeaseManager;
use keldstone_sqlx::{
    CREATE_SESSIONS_TABLE_SQL, SqlxIdempotencyStore, SqlxSessionStore, setup_idempotency,
};
use keldstone_storage::Storage;
use keldstone_storage::upload_route::SignedUploadHandler;
use keldstone_storage::{
    SignedDownloadHandler,
    signed_upload::{sign_download, sign_upload},
};
use keldstone_testkit::{MockResponse, MockUpstream, RecordedRequest};
use keldstone_webhook::{timestamped_signature, verify_timestamped_signature};
use keldstone_webhooks::{
    DeliveryStatus, NewWebhookEndpoint, PREVIOUS_SIGNATURE_HEADER, SIGNATURE_HEADER,
    TIMESTAMP_HEADER, WebhookConfig, WebhookDispatcher, WebhookEvent,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::SqlitePool;
use sqlx::sqlite::SqlitePoolOptions;

const EPOCHS: [(&str, u64); 2] = [
    ("2020-01-01T00:00:00Z", 1_577_836_800),
    ("2040-01-01T00:00:00Z", 2_208_988_800),
];

fn manual_clock(unix_secs: u64) -> Arc<ManualClock> {
    Arc::new(ManualClock::new(
        UNIX_EPOCH + Duration::from_secs(unix_secs),
    ))
}

async fn sqlite_pool() -> SqlitePool {
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("in-memory sqlite pool")
}

fn cookie_value(response: &TestResponse, name: &str) -> String {
    let header = response
        .header_str("set-cookie")
        .expect("set-cookie header");
    let pair = header.split(';').next().expect("cookie pair");
    let (cookie_name, value) = pair.split_once('=').expect("cookie name and value");
    assert_eq!(cookie_name, name);
    value.to_owned()
}

async fn visit(ctx: Ctx<(), ()>) -> Text<String> {
    let session = ctx
        .extensions()
        .get::<Session>()
        .expect("session middleware");
    let visits = session.get::<u32>("visits").unwrap_or(0) + 1;
    session
        .set("visits", visits)
        .expect("serialize visit count");
    Text(visits.to_string())
}

async fn create_order(ctx: Ctx<(), Arc<AtomicUsize>>) -> Response {
    let value = ctx.state().fetch_add(1, Ordering::SeqCst);
    Response::full(StatusCode::OK, format!("value-{value}").into_bytes())
}

async fn cached_value(ctx: Ctx<(), Arc<AtomicUsize>>) -> Response {
    let value = ctx.state().fetch_add(1, Ordering::SeqCst);
    Response::full(StatusCode::OK, format!("value-{value}").into_bytes())
}

#[derive(Debug, Serialize, Deserialize)]
struct EpochJob {
    value: u32,
}

impl Job for EpochJob {
    const NAME: &'static str = "clock_epoch_job";
}

fn header<'a>(request: &'a RecordedRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

#[tokio::test]
async fn sessions_and_sqlx_store_expire_on_the_same_manual_clock() {
    for (label, epoch) in EPOCHS {
        let manual = manual_clock(epoch);
        let clock: Arc<dyn Clock> = manual.clone();
        let pool = sqlite_pool().await;
        sqlx::query(CREATE_SESSIONS_TABLE_SQL)
            .execute(&pool)
            .await
            .expect("create sessions table");
        let store = SqlxSessionStore::from_pool(pool.clone()).with_clock(Arc::clone(&clock));
        let direct_store = store.clone();
        let mut app = App::new(()).layer(
            Sessions::new(store, Key::from(&[7_u8; 64]))
                .secure(false)
                .ttl(Duration::from_secs(60))
                .with_clock(Arc::clone(&clock)),
        );
        app.get("/visit")
            .input::<()>()
            .handle(visit)
            .expect("register visit route");
        let client = TestClient::new(app);

        let first = client.get("/visit").send().await.expect("first visit");
        assert_eq!(first.status(), StatusCode::OK, "epoch {label}");
        assert_eq!(first.text().expect("visit body"), "1", "epoch {label}");
        let first_cookie = cookie_value(&first, "session");
        assert!(!first_cookie.is_empty(), "epoch {label}");

        let second = client
            .get("/visit")
            .cookie("session", &first_cookie)
            .send()
            .await
            .expect("second visit");
        assert_eq!(second.text().expect("visit body"), "2", "epoch {label}");

        let session_id: String = sqlx::query_scalar("SELECT id FROM keldstone_sessions")
            .fetch_one(&pool)
            .await
            .expect("saved session row");
        assert!(
            direct_store
                .load(&session_id)
                .await
                .expect("load saved session")
                .is_some(),
            "the store must agree with the middleware before expiry at epoch {label}"
        );

        manual.advance(Duration::from_secs(61));
        assert!(
            direct_store
                .load(&session_id)
                .await
                .expect("load expired session")
                .is_none(),
            "the session store used a different clock source at epoch {label}"
        );

        let expired = client
            .get("/visit")
            .cookie("session", &first_cookie)
            .send()
            .await
            .expect("expired visit");
        assert_eq!(expired.text().expect("visit body"), "1", "epoch {label}");
        let replacement_cookie = cookie_value(&expired, "session");
        assert_ne!(replacement_cookie, first_cookie, "epoch {label}");

        direct_store
            .purge_expired()
            .await
            .expect("purge expired sessions");
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_sessions")
            .fetch_one(&pool)
            .await
            .expect("count sessions");
        assert_eq!(remaining, 1, "expired sessions were not purged at {label}");
    }
}

#[tokio::test]
async fn idempotency_and_sqlx_store_replay_and_expire_on_the_manual_clock() {
    for (label, epoch) in EPOCHS {
        let manual = manual_clock(epoch);
        let clock: Arc<dyn Clock> = manual.clone();
        let pool = sqlite_pool().await;
        setup_idempotency(&pool)
            .await
            .expect("create idempotency table");
        let store =
            Arc::new(SqlxIdempotencyStore::from_pool(pool.clone()).with_clock(Arc::clone(&clock)));
        let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(
            Idempotency::new(
                IdempotencyConfig::new()
                    .ttl(Duration::from_secs(30))
                    .in_progress_ttl(Duration::from_secs(5)),
            )
            .with_clock(Arc::clone(&clock))
            .with_store(store.clone()),
        );
        app.post("/orders")
            .input::<()>()
            .handle(create_order)
            .expect("register order route");
        let client = TestClient::new(app);

        let first = client
            .post("/orders")
            .header("idempotency-key", "order-1")
            .body(b"payload".to_vec())
            .send()
            .await
            .expect("first order");
        assert_eq!(first.status(), StatusCode::OK, "epoch {label}");
        assert_eq!(
            first.text().expect("order body"),
            "value-0",
            "epoch {label}"
        );

        let replay = client
            .post("/orders")
            .header("idempotency-key", "order-1")
            .body(b"payload".to_vec())
            .send()
            .await
            .expect("replayed order");
        assert_eq!(
            replay.text().expect("order body"),
            "value-0",
            "epoch {label}"
        );
        assert_eq!(
            replay.header_str("idempotent-replayed"),
            Some("true"),
            "epoch {label}"
        );

        let mismatch = client
            .post("/orders")
            .header("idempotency-key", "order-1")
            .body(b"different".to_vec())
            .send()
            .await
            .expect("mismatched order");
        assert_eq!(
            mismatch.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "epoch {label}"
        );

        manual.advance(Duration::from_secs(30));
        let after_expiry = client
            .post("/orders")
            .header("idempotency-key", "order-1")
            .body(b"payload".to_vec())
            .send()
            .await
            .expect("order after expiry");
        assert_eq!(
            after_expiry.text().expect("order body"),
            "value-1",
            "the idempotency store used a different clock source at epoch {label}"
        );
        assert_eq!(after_expiry.header_str("idempotent-replayed"), None);

        let ttl = Duration::from_secs(30);
        let in_progress_ttl = Duration::from_secs(5);
        assert!(matches!(
            store
                .begin("lease-key", "fingerprint", ttl, in_progress_ttl)
                .await
                .expect("claim in-progress lease"),
            IdempotencyClaim::Acquired
        ));
        match store
            .begin("lease-key", "fingerprint", ttl, in_progress_ttl)
            .await
            .expect("read in-progress lease")
        {
            IdempotencyClaim::InProgress { retry_after } => {
                assert!(retry_after > Duration::ZERO, "epoch {label}");
                assert!(retry_after <= in_progress_ttl, "epoch {label}");
            }
            other => panic!("expected an in-progress claim at epoch {label}, got {other:?}"),
        }
        manual.advance(Duration::from_secs(6));
        assert!(matches!(
            store
                .begin("lease-key", "fingerprint", ttl, in_progress_ttl)
                .await
                .expect("reclaim expired lease"),
            IdempotencyClaim::Acquired
        ));

        let stored = IdempotencyResponse {
            status: StatusCode::CREATED,
            headers: http::HeaderMap::new(),
            body: b"stored".to_vec().into(),
        };
        store
            .complete("lease-key", "fingerprint", stored, ttl)
            .await
            .expect("complete claim");
        assert!(matches!(
            store
                .begin("lease-key", "fingerprint", ttl, in_progress_ttl)
                .await
                .expect("replay completed claim"),
            IdempotencyClaim::Completed(_)
        ));
        manual.advance(Duration::from_secs(31));
        assert!(matches!(
            store
                .begin("lease-key", "fingerprint", ttl, in_progress_ttl)
                .await
                .expect("reclaim expired completed claim"),
            IdempotencyClaim::Acquired
        ));
    }
}

#[tokio::test]
async fn signed_storage_handlers_enforce_token_expiry_at_both_epochs() {
    for (label, epoch) in EPOCHS {
        let manual = manual_clock(epoch);
        let clock: Arc<dyn Clock> = manual.clone();
        let storage = Storage::memory();
        storage.put("a.txt", "hello").await.expect("seed object");
        let mut app = App::new(());
        app.get("/download")
            .handle_raw(
                SignedDownloadHandler::new(storage.clone(), b"secret".to_vec())
                    .with_clock(Arc::clone(&clock)),
            )
            .expect("register download route");
        let client = TestClient::new(app);

        let expires = manual.now_unix() + 60;
        let token = sign_download(b"secret", "a.txt", expires, "text/plain");
        let fresh = client
            .get("/download")
            .header("x-keldstone-download-token", &token)
            .send()
            .await
            .expect("fresh download");
        assert_eq!(fresh.status(), StatusCode::OK, "epoch {label}");
        assert_eq!(
            fresh.text().expect("download body"),
            "hello",
            "epoch {label}"
        );

        manual.advance(Duration::from_secs(61));
        let expired = client
            .get("/download")
            .header("x-keldstone-download-token", &token)
            .send()
            .await
            .expect("expired download");
        assert_eq!(
            expired.status(),
            StatusCode::BAD_REQUEST,
            "the download handler used a different clock source at epoch {label}"
        );
        assert!(
            expired
                .text()
                .expect("download error body")
                .contains("download token expired"),
            "epoch {label}"
        );

        let upload_manual = manual_clock(epoch);
        let upload_clock: Arc<dyn Clock> = upload_manual.clone();
        let uploads = Storage::memory();
        let mut upload_app = App::new(());
        upload_app
            .post("/upload")
            .handle_raw(
                SignedUploadHandler::new(uploads.clone(), b"secret".to_vec())
                    .with_clock(Arc::clone(&upload_clock)),
            )
            .expect("register upload route");
        let upload_client = TestClient::new(upload_app);
        let upload_expires = upload_manual.now_unix() + 60;
        let upload_token = sign_upload(
            b"secret",
            "inbox/hello.txt",
            upload_expires,
            16,
            "text/plain",
        );
        let uploaded = upload_client
            .post("/upload")
            .header("x-keldstone-upload-token", &upload_token)
            .header("content-type", "text/plain")
            .body(b"hello".to_vec())
            .send()
            .await
            .expect("fresh upload");
        assert_eq!(uploaded.status(), StatusCode::NO_CONTENT, "epoch {label}");
        assert_eq!(
            uploads
                .get("inbox/hello.txt")
                .await
                .expect("uploaded object"),
            "hello",
            "epoch {label}"
        );

        upload_manual.advance(Duration::from_secs(61));
        let upload_expired = upload_client
            .post("/upload")
            .header("x-keldstone-upload-token", &upload_token)
            .header("content-type", "text/plain")
            .body(b"hello".to_vec())
            .send()
            .await
            .expect("expired upload");
        assert_eq!(
            upload_expired.status(),
            StatusCode::BAD_REQUEST,
            "the upload handler used a different clock source at epoch {label}"
        );
    }
}

#[tokio::test]
async fn cache_ttl_and_stale_window_follow_the_manual_clock() {
    for (label, epoch) in EPOCHS {
        let manual = manual_clock(epoch);
        let clock: Arc<dyn Clock> = manual.clone();
        let cache = Cache::<String>::memory_with(
            CacheConfig::new(Duration::from_secs(10))
                .stale_while_revalidate(Duration::from_secs(30)),
        )
        .with_clock(Arc::clone(&clock));

        cache
            .set("epoch", "v1".to_owned())
            .await
            .expect("cache set");
        assert_eq!(
            cache.get("epoch").await.expect("cache get").as_deref(),
            Some("v1"),
            "epoch {label}"
        );

        manual.advance(Duration::from_secs(10));
        assert_eq!(
            cache.get("epoch").await.expect("stale cache get"),
            None,
            "epoch {label}"
        );

        let calls = Arc::new(AtomicUsize::new(0));
        let loader_calls = Arc::clone(&calls);
        let refreshed = cache
            .get_or_load("epoch", &[], move || async move {
                loader_calls.fetch_add(1, Ordering::SeqCst);
                Ok("v2".to_owned())
            })
            .await
            .expect("refresh stale entry");
        assert_eq!(refreshed, "v2", "epoch {label}");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "epoch {label}");

        // The refreshed entry expires at T+20 and its stale window ends at T+50.
        // At T+25 it is stale, so a failing loader must fall back to the stale
        // value. At T+50 the window has ended and the failure must surface.
        manual.advance(Duration::from_secs(15));
        assert_eq!(
            cache.get("epoch").await.expect("stale cache get"),
            None,
            "epoch {label}"
        );
        let loader_calls = Arc::clone(&calls);
        let stale = cache
            .get_or_load("epoch", &[], move || async move {
                loader_calls.fetch_add(1, Ordering::SeqCst);
                Err(CacheError::loader("database unavailable"))
            })
            .await
            .expect("stale fallback inside the stale window");
        assert_eq!(stale, "v2", "epoch {label}");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "epoch {label}");

        manual.advance(Duration::from_secs(25));
        let loader_calls = Arc::clone(&calls);
        let error = cache
            .get_or_load("epoch", &[], move || async move {
                loader_calls.fetch_add(1, Ordering::SeqCst);
                Err(CacheError::loader("database unavailable"))
            })
            .await
            .expect_err("loader failure after the stale window");
        assert_eq!(error.to_string(), "database unavailable", "epoch {label}");
        assert_eq!(calls.load(Ordering::SeqCst), 3, "epoch {label}");
    }
}

#[tokio::test]
async fn response_cache_expiry_and_age_use_the_manual_clock() {
    for (label, epoch) in EPOCHS {
        let manual = manual_clock(epoch);
        let clock: Arc<dyn Clock> = manual.clone();
        let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(
            ResponseCache::new(ResponseCacheConfig::new(Duration::from_secs(10)))
                .with_clock(Arc::clone(&clock)),
        );
        app.get("/cached")
            .input::<()>()
            .handle(cached_value)
            .expect("register cached route");
        let client = TestClient::new(app);

        let first = client.get("/cached").send().await.expect("first response");
        assert_eq!(
            first.text().expect("response body"),
            "value-0",
            "epoch {label}"
        );

        let hit = client.get("/cached").send().await.expect("cache hit");
        assert_eq!(
            hit.text().expect("response body"),
            "value-0",
            "epoch {label}"
        );
        assert_eq!(hit.header_str("age"), Some("0"), "epoch {label}");

        manual.advance(Duration::from_secs(5));
        let aged = client.get("/cached").send().await.expect("aged cache hit");
        assert_eq!(
            aged.text().expect("response body"),
            "value-0",
            "epoch {label}"
        );
        assert_eq!(aged.header_str("age"), Some("5"), "epoch {label}");

        manual.advance(Duration::from_secs(6));
        let refreshed = client
            .get("/cached")
            .send()
            .await
            .expect("response after expiry");
        assert_eq!(
            refreshed.text().expect("response body"),
            "value-1",
            "the response cache used a different clock source at epoch {label}"
        );
    }
}

#[tokio::test]
async fn jobs_scheduling_and_rate_windows_use_the_manual_clock() {
    for (label, epoch) in EPOCHS {
        let manual = manual_clock(epoch);
        let clock: Arc<dyn Clock> = manual.clone();
        let pool = sqlite_pool().await;
        setup_sqlite(&pool).await.expect("create jobs schema");
        let client = JobClient::sqlite_with_clock(pool.clone(), Arc::clone(&clock));

        let executed = Arc::new(AtomicUsize::new(0));
        let worker = Worker::new(client.clone(), Arc::clone(&executed)).register::<EpochJob, _, _>(
            |context, job| {
                let executed = Arc::clone(context.state());
                async move {
                    assert_eq!(job.value, 7);
                    executed.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            },
        );
        let id = client
            .enqueue_with_options(
                EpochJob { value: 7 },
                JobOptions {
                    delay: Some(Duration::from_secs(30)),
                    max_attempts: 1,
                    ..JobOptions::default()
                },
            )
            .await
            .expect("enqueue delayed job");
        assert!(
            !worker.run_once().await.expect("claim before due"),
            "epoch {label}"
        );
        manual.advance(Duration::from_secs(29));
        assert!(
            !worker.run_once().await.expect("claim one second early"),
            "epoch {label}"
        );
        manual.advance(Duration::from_secs(1));
        assert!(
            worker.run_once().await.expect("claim at due time"),
            "the jobs backend used a different clock source at epoch {label}"
        );
        assert_eq!(executed.load(Ordering::SeqCst), 1, "epoch {label}");
        let summary = client
            .get(&id)
            .await
            .expect("read job summary")
            .expect("job exists");
        assert_eq!(summary.status, JobStatus::Completed, "epoch {label}");

        let rate_executed = Arc::new(AtomicUsize::new(0));
        let rate_worker = Worker::new(client.clone(), Arc::clone(&rate_executed))
            .queues(["rate"])
            .queue_rate_limit("rate", 1, Duration::from_secs(10))
            .expect("valid queue rate limit")
            .register::<EpochJob, _, _>(|context, _job| {
                let executed = Arc::clone(context.state());
                async move {
                    executed.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            });
        for value in 0..2 {
            client
                .enqueue_with_options(
                    EpochJob { value },
                    JobOptions {
                        queue: "rate".to_owned(),
                        max_attempts: 1,
                        ..JobOptions::default()
                    },
                )
                .await
                .expect("enqueue rate-limited job");
        }
        assert!(
            rate_worker.run_once().await.expect("first rate start"),
            "epoch {label}"
        );
        assert!(
            !rate_worker
                .run_once()
                .await
                .expect("second start in the same window"),
            "epoch {label}"
        );
        manual.advance(Duration::from_secs(9));
        assert!(
            !rate_worker
                .run_once()
                .await
                .expect("start before window reset"),
            "epoch {label}"
        );
        manual.advance(Duration::from_secs(1));
        assert!(
            rate_worker.run_once().await.expect("start at window reset"),
            "the jobs rate window used a different clock source at epoch {label}"
        );
        assert_eq!(rate_executed.load(Ordering::SeqCst), 2, "epoch {label}");
    }
}

#[tokio::test]
async fn fenced_leases_expire_and_rotate_on_the_manual_clock() {
    for (label, epoch) in EPOCHS {
        let manual = manual_clock(epoch);
        let clock: Arc<dyn Clock> = manual.clone();
        let leases = LeaseManager::memory_with_clock(Arc::clone(&clock));
        let mut first = leases
            .try_acquire("epoch:lease", Duration::from_secs(30))
            .await
            .expect("acquire lease")
            .expect("lease available");
        let first_token = first.fencing_token();

        manual.advance(Duration::from_secs(31));
        assert!(
            leases
                .inspect("epoch:lease")
                .await
                .expect("inspect expired lease")
                .is_none(),
            "epoch {label}"
        );
        assert!(
            !first
                .renew(Duration::from_secs(30))
                .await
                .expect("renew expired lease"),
            "epoch {label}"
        );
        let replacement = leases
            .try_acquire("epoch:lease", Duration::from_secs(30))
            .await
            .expect("reacquire lease")
            .expect("released lease available");
        assert!(replacement.fencing_token() > first_token, "epoch {label}");
        assert!(
            replacement
                .release()
                .await
                .expect("release replacement lease"),
            "epoch {label}"
        );
    }
}

#[tokio::test]
async fn inbound_webhook_verifier_tolerance_and_replay_use_the_manual_clock() {
    for (label, epoch) in EPOCHS {
        let manual = manual_clock(epoch);
        let clock: Arc<dyn Clock> = manual.clone();
        let app = keldstone_docs_examples::webhooks::inbound_app(Arc::clone(&clock))
            .expect("build inbound webhook app");
        let client = TestClient::new(app);

        let body = br#"{"event":"invoice.paid","id":"evt_1"}"#;
        let timestamp = manual.now_unix().to_string();
        let signature = timestamped_signature(
            keldstone_docs_examples::webhooks::INBOUND_SECRET,
            &timestamp,
            body,
        );
        let accepted = client
            .post("/hooks/inbound")
            .header("content-type", "application/json")
            .header(TIMESTAMP_HEADER, &timestamp)
            .header(SIGNATURE_HEADER, &format!("sha256={signature}"))
            .body(body.to_vec())
            .send()
            .await
            .expect("valid inbound webhook");
        assert_eq!(accepted.status(), StatusCode::OK, "epoch {label}");
        assert_eq!(
            accepted.text().expect("webhook body"),
            "accepted",
            "epoch {label}"
        );

        let replay = client
            .post("/hooks/inbound")
            .header("content-type", "application/json")
            .header(TIMESTAMP_HEADER, &timestamp)
            .header(SIGNATURE_HEADER, &format!("sha256={signature}"))
            .body(body.to_vec())
            .send()
            .await
            .expect("replayed inbound webhook");
        assert_eq!(replay.status(), StatusCode::UNAUTHORIZED, "epoch {label}");

        manual.advance(Duration::from_secs(301));
        let fresh_body = br#"{"event":"invoice.paid","id":"evt_2"}"#;
        let fresh_timestamp = manual.now_unix().to_string();
        let fresh_signature = timestamped_signature(
            keldstone_docs_examples::webhooks::INBOUND_SECRET,
            &fresh_timestamp,
            fresh_body,
        );
        let fresh = client
            .post("/hooks/inbound")
            .header("content-type", "application/json")
            .header(TIMESTAMP_HEADER, &fresh_timestamp)
            .header(SIGNATURE_HEADER, &format!("sha256={fresh_signature}"))
            .body(fresh_body.to_vec())
            .send()
            .await
            .expect("fresh inbound webhook");
        assert_eq!(
            fresh.status(),
            StatusCode::OK,
            "the inbound verifier used a different clock source at epoch {label}"
        );

        let stale = client
            .post("/hooks/inbound")
            .header("content-type", "application/json")
            .header(TIMESTAMP_HEADER, &timestamp)
            .header(SIGNATURE_HEADER, &format!("sha256={signature}"))
            .body(body.to_vec())
            .send()
            .await
            .expect("stale inbound webhook");
        assert_eq!(stale.status(), StatusCode::UNAUTHORIZED, "epoch {label}");
    }
}

#[tokio::test]
async fn webhook_dispatcher_signs_rotates_and_prunes_on_the_manual_clock() {
    for (label, epoch) in EPOCHS {
        let manual = manual_clock(epoch);
        let clock: Arc<dyn Clock> = manual.clone();
        let upstream = MockUpstream::start().await.expect("mock upstream");
        upstream.queue(MockResponse::new(StatusCode::OK));

        let config = WebhookConfig::default()
            .url_policy(UrlPolicy::public_only().allow_host("127.0.0.1"))
            .retry_backoff(Duration::from_millis(1))
            .max_attempts(1)
            .secret_grace(Duration::from_secs(60));
        let jobs = JobClient::memory_with_clock(Arc::clone(&clock));
        let dispatcher = WebhookDispatcher::memory_with_config(jobs, config)
            .expect("webhook dispatcher")
            .with_clock(Arc::clone(&clock));
        let created = dispatcher
            .create_endpoint(NewWebhookEndpoint::new(
                "owner_epoch",
                format!("{}/hook", upstream.base_url()),
                ["invoice.paid"],
            ))
            .await
            .expect("create endpoint");
        let rotated = dispatcher
            .rotate_secret(&created.endpoint.id)
            .await
            .expect("rotate secret");

        manual.advance(Duration::from_secs(61));
        let deliveries = dispatcher
            .dispatch(WebhookEvent::new(
                "owner_epoch",
                "invoice.paid",
                json!({"invoice": 42}),
            ))
            .await
            .expect("dispatch event");
        let worker = dispatcher.worker(());
        assert!(
            worker.run_once().await.expect("run webhook worker"),
            "epoch {label}"
        );
        let delivery = dispatcher
            .delivery(&deliveries[0])
            .await
            .expect("read delivery")
            .expect("delivery exists");
        assert_eq!(delivery.status, DeliveryStatus::Succeeded, "epoch {label}");

        let requests = upstream.requests();
        assert_eq!(requests.len(), 1, "epoch {label}");
        let request = &requests[0];
        let timestamp = header(request, TIMESTAMP_HEADER).expect("timestamp header");
        assert_eq!(
            timestamp,
            manual.now_unix().to_string(),
            "the dispatcher used a different clock source at epoch {label}"
        );
        let signature = header(request, SIGNATURE_HEADER).expect("signature header");
        assert!(
            verify_timestamped_signature(
                rotated.secret_bytes(),
                timestamp,
                &request.body,
                signature
            ),
            "epoch {label}"
        );
        assert!(
            header(request, PREVIOUS_SIGNATURE_HEADER).is_none(),
            "the rotated-out secret was still usable after its grace period at epoch {label}"
        );

        let fresh_retention = dispatcher
            .purge_deliveries_with_defaults()
            .await
            .expect("run retention");
        assert_eq!(fresh_retention.removed, 0, "epoch {label}");
        manual.advance(Duration::from_secs(31 * 24 * 60 * 60));
        let aged_retention = dispatcher
            .purge_deliveries_with_defaults()
            .await
            .expect("run aged retention");
        assert_eq!(
            aged_retention.removed, 1,
            "the dispatcher retention cutoff used a different clock source at epoch {label}"
        );

        upstream.shutdown().await.expect("shutdown upstream");
    }
}
