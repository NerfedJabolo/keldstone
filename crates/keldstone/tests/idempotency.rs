#![cfg(feature = "idempotency")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use keldstone::{
    App, Ctx, Idempotency, IdempotencyClaim, IdempotencyConfig, IdempotencyResponse,
    IdempotencyScope, IdempotencyStore, MemoryIdempotencyStore, Middleware, NextHttp,
    RequestContext, Response, ResponseFuture,
};
use keldstone_clock::ManualClock;

use support::{TestServer, send};

mod support;

type Counter = Arc<AtomicUsize>;

async fn create(ctx: Ctx<(), Counter>) -> Response {
    let count = ctx.state().fetch_add(1, Ordering::SeqCst);
    Response::full(StatusCode::OK, format!("value-{count}").into_bytes())
}

async fn sometimes_fails(ctx: Ctx<(), Counter>) -> Response {
    let count = ctx.state().fetch_add(1, Ordering::SeqCst);
    if count == 0 {
        Response::full(StatusCode::INTERNAL_SERVER_ERROR, b"temporary".to_vec())
    } else {
        Response::full(StatusCode::OK, format!("value-{count}").into_bytes())
    }
}

async fn cookie_response(ctx: Ctx<(), Counter>) -> Response {
    let count = ctx.state().fetch_add(1, Ordering::SeqCst);
    Response::full(StatusCode::OK, format!("value-{count}").into_bytes()).with_header(
        header::SET_COOKIE,
        HeaderValue::from_static("session=abc; Path=/"),
    )
}

struct ScopeFromHeader;

impl<S: Send + Sync + 'static> Middleware<S> for ScopeFromHeader {
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        if let Some(scope) = ctx
            .headers()
            .get("x-test-scope")
            .and_then(|value| std::str::from_utf8(value).ok())
            .map(str::to_owned)
        {
            ctx.extensions_mut().insert(IdempotencyScope(scope));
        }
        next.run(ctx)
    }
}

#[tokio::test]
async fn replays_completed_responses_and_rejects_key_reuse() {
    let mut app =
        App::new(Arc::new(AtomicUsize::new(0))).layer(Idempotency::new(IdempotencyConfig::new()));
    app.post("/items").input::<()>().handle(create).unwrap();
    let server = TestServer::start(app).await;

    let first = send(
        server.addr,
        "POST",
        "/items",
        &[("Idempotency-Key", "abc")],
        b"payload",
    )
    .await;
    assert_eq!(first.status, 200);
    assert_eq!(first.body, b"value-0");
    assert_eq!(first.header("idempotent-replayed"), None);

    let replay = send(
        server.addr,
        "POST",
        "/items",
        &[("Idempotency-Key", "abc")],
        b"payload",
    )
    .await;
    assert_eq!(replay.status, 200);
    assert_eq!(replay.body, b"value-0");
    assert_eq!(replay.header("idempotent-replayed"), Some("true"));

    let mismatch = send(
        server.addr,
        "POST",
        "/items",
        &[("Idempotency-Key", "abc")],
        b"different",
    )
    .await;
    assert_eq!(mismatch.status, 422);

    let missing = send(server.addr, "POST", "/items", &[], b"payload").await;
    assert_eq!(missing.status, 400);

    let malformed = send(
        server.addr,
        "POST",
        "/items",
        &[("Idempotency-Key", "bad key")],
        b"payload",
    )
    .await;
    assert_eq!(malformed.status, 400);
    server.stop().await;
}

#[tokio::test]
async fn colon_containing_scopes_and_keys_do_not_share_a_store_key() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0)))
        .layer(ScopeFromHeader)
        .layer(Idempotency::new(IdempotencyConfig::new().namespace("api")));
    app.post("/items").input::<()>().handle(create).unwrap();
    let server = TestServer::start(app).await;

    let first = send(
        server.addr,
        "POST",
        "/items",
        &[("Idempotency-Key", "abc"), ("x-test-scope", "user:1")],
        b"payload",
    )
    .await;
    assert_eq!(first.status, 200);
    assert_eq!(first.body, b"value-0");
    assert_eq!(first.header("idempotent-replayed"), None);

    let second = send(
        server.addr,
        "POST",
        "/items",
        &[("Idempotency-Key", "1:abc"), ("x-test-scope", "user")],
        b"payload",
    )
    .await;
    assert_eq!(second.status, 200);
    assert_eq!(second.body, b"value-1");
    assert_eq!(second.header("idempotent-replayed"), None);

    let replay = send(
        server.addr,
        "POST",
        "/items",
        &[("Idempotency-Key", "abc"), ("x-test-scope", "user:1")],
        b"payload",
    )
    .await;
    assert_eq!(replay.status, 200);
    assert_eq!(replay.body, b"value-0");
    assert_eq!(replay.header("idempotent-replayed"), Some("true"));
    server.stop().await;
}

#[tokio::test]
async fn failed_responses_and_set_cookie_responses_release_the_claim() {
    let mut app =
        App::new(Arc::new(AtomicUsize::new(0))).layer(Idempotency::new(IdempotencyConfig::new()));
    app.post("/fail")
        .input::<()>()
        .handle(sometimes_fails)
        .unwrap();
    app.post("/cookie")
        .input::<()>()
        .handle(cookie_response)
        .unwrap();
    let server = TestServer::start(app).await;

    let first = send(
        server.addr,
        "POST",
        "/fail",
        &[("Idempotency-Key", "retry")],
        b"payload",
    )
    .await;
    assert_eq!(first.status, 500);
    assert_eq!(first.body, b"temporary");
    let second = send(
        server.addr,
        "POST",
        "/fail",
        &[("Idempotency-Key", "retry")],
        b"payload",
    )
    .await;
    assert_eq!(second.status, 200);
    assert_eq!(second.body, b"value-1");

    let first = send(
        server.addr,
        "POST",
        "/cookie",
        &[("Idempotency-Key", "cookie")],
        b"payload",
    )
    .await;
    let second = send(
        server.addr,
        "POST",
        "/cookie",
        &[("Idempotency-Key", "cookie")],
        b"payload",
    )
    .await;
    assert_eq!(first.body, b"value-2");
    assert_eq!(second.body, b"value-3");
    server.stop().await;
}

#[tokio::test]
async fn injected_clock_controls_claim_and_in_progress_expiry() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let store = MemoryIdempotencyStore::new(16).with_clock(clock.clone());
    let ttl = Duration::from_secs(60);
    let in_progress_ttl = Duration::from_secs(10);

    assert!(matches!(
        store
            .begin("key", "fingerprint", ttl, in_progress_ttl)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    match store
        .begin("key", "fingerprint", ttl, in_progress_ttl)
        .await
        .unwrap()
    {
        IdempotencyClaim::InProgress { retry_after } => {
            assert_eq!(retry_after, in_progress_ttl);
        }
        other => panic!("expected an in-progress claim, got {other:?}"),
    }

    clock.advance(Duration::from_secs(9));
    match store
        .begin("key", "fingerprint", ttl, in_progress_ttl)
        .await
        .unwrap()
    {
        IdempotencyClaim::InProgress { retry_after } => {
            assert_eq!(retry_after, Duration::from_secs(1));
        }
        other => panic!("expected an in-progress claim, got {other:?}"),
    }

    clock.advance(Duration::from_secs(1));
    assert!(matches!(
        store
            .begin("key", "fingerprint", ttl, in_progress_ttl)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));

    let response = IdempotencyResponse {
        status: StatusCode::OK,
        headers: HeaderMap::new(),
        body: Bytes::from_static(b"stored"),
    };
    store
        .complete("key", "fingerprint", response, ttl)
        .await
        .unwrap();
    match store
        .begin("key", "fingerprint", ttl, in_progress_ttl)
        .await
        .unwrap()
    {
        IdempotencyClaim::Completed(stored) => {
            assert_eq!(stored.status, StatusCode::OK);
            assert_eq!(stored.body.as_ref(), b"stored");
        }
        other => panic!("expected a completed response, got {other:?}"),
    }

    clock.advance(Duration::from_secs(60));
    assert!(matches!(
        store
            .begin("key", "fingerprint", ttl, in_progress_ttl)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
}

#[tokio::test]
async fn injected_clock_controls_completed_response_replay_expiry() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(
        Idempotency::new(IdempotencyConfig::new().ttl(Duration::from_secs(60)))
            .with_clock(clock.clone()),
    );
    app.post("/items").input::<()>().handle(create).unwrap();
    let server = TestServer::start(app).await;

    let first = send(
        server.addr,
        "POST",
        "/items",
        &[("Idempotency-Key", "abc")],
        b"payload",
    )
    .await;
    assert_eq!(first.body, b"value-0");
    assert_eq!(first.header("idempotent-replayed"), None);

    clock.advance(Duration::from_secs(59));
    let replay = send(
        server.addr,
        "POST",
        "/items",
        &[("Idempotency-Key", "abc")],
        b"payload",
    )
    .await;
    assert_eq!(replay.body, b"value-0");
    assert_eq!(replay.header("idempotent-replayed"), Some("true"));

    clock.advance(Duration::from_secs(1));
    let expired = send(
        server.addr,
        "POST",
        "/items",
        &[("Idempotency-Key", "abc")],
        b"payload",
    )
    .await;
    assert_eq!(expired.body, b"value-1");
    assert_eq!(expired.header("idempotent-replayed"), None);
    server.stop().await;
}

#[tokio::test]
async fn idempotency_clock_rollback_and_far_future_jumps_do_not_panic() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let store = MemoryIdempotencyStore::new(16).with_clock(clock.clone());
    let ttl = Duration::from_secs(60);
    let in_progress_ttl = Duration::from_secs(10);

    assert!(matches!(
        store
            .begin("key", "fingerprint", ttl, in_progress_ttl)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    clock.advance(Duration::from_secs(5));
    clock.set_elapsed(Duration::ZERO);
    match store
        .begin("key", "fingerprint", ttl, in_progress_ttl)
        .await
        .unwrap()
    {
        IdempotencyClaim::InProgress { retry_after } => {
            assert_eq!(retry_after, in_progress_ttl);
        }
        other => panic!("expected an in-progress claim, got {other:?}"),
    }

    clock.set_elapsed(Duration::from_secs(i64::MAX as u64));
    assert!(matches!(
        store
            .begin("future", "fingerprint", ttl, in_progress_ttl)
            .await
            .unwrap(),
        IdempotencyClaim::Acquired
    ));
    let response = IdempotencyResponse {
        status: StatusCode::OK,
        headers: HeaderMap::new(),
        body: Bytes::from_static(b"stored"),
    };
    store
        .complete("future", "fingerprint", response, ttl)
        .await
        .unwrap();

    clock.set_elapsed(Duration::ZERO);
    assert!(matches!(
        store
            .begin("future", "fingerprint", ttl, in_progress_ttl)
            .await
            .unwrap(),
        IdempotencyClaim::Completed(_)
    ));
}

#[cfg(feature = "testing")]
#[derive(Clone)]
struct CancelState {
    calls: Arc<AtomicUsize>,
    started: Arc<tokio::sync::Notify>,
}

#[cfg(feature = "testing")]
async fn cancel_probe(ctx: Ctx<(), CancelState>) -> Response {
    let call = ctx.state().calls.fetch_add(1, Ordering::SeqCst);
    if call == 0 {
        ctx.state().started.notify_one();
        std::future::pending::<()>().await;
    }
    Response::full(StatusCode::OK, format!("value-{call}").into_bytes())
}

#[cfg(feature = "testing")]
fn cancellation_app(config: IdempotencyConfig) -> (App<CancelState>, CancelState) {
    let state = CancelState {
        calls: Arc::new(AtomicUsize::new(0)),
        started: Arc::new(tokio::sync::Notify::new()),
    };
    let mut app = App::new(state.clone()).layer(Idempotency::new(config));
    app.post("/cancel")
        .input::<()>()
        .handle(cancel_probe)
        .unwrap();
    (app, state)
}

#[cfg(feature = "testing")]
async fn cancel_started_request(
    client: &keldstone::testing::TestClient<CancelState>,
    started: &tokio::sync::Notify,
) {
    let request = client
        .post("/cancel")
        .header("Idempotency-Key", "cancel")
        .body("payload")
        .send();
    let mut request = Box::pin(request);
    tokio::select! {
        result = &mut request => panic!("request completed before cancellation: {result:?}"),
        _ = started.notified() => {}
    }
    drop(request);
}

#[cfg(feature = "testing")]
#[tokio::test]
async fn cancelled_request_keeps_its_pending_claim_by_default() {
    let (app, state) =
        cancellation_app(IdempotencyConfig::new().in_progress_ttl(Duration::from_secs(30)));
    let client = app.test_client();

    cancel_started_request(&client, &state.started).await;

    let retry = client
        .post("/cancel")
        .header("Idempotency-Key", "cancel")
        .body("payload")
        .send()
        .await
        .unwrap();
    assert_eq!(retry.status(), StatusCode::CONFLICT);
    assert!(retry.header_str("retry-after").is_some());
    assert_eq!(state.calls.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "testing")]
#[tokio::test]
async fn abort_on_cancel_releases_the_pending_claim_asynchronously() {
    let (app, state) = cancellation_app(
        IdempotencyConfig::new()
            .in_progress_ttl(Duration::from_secs(30))
            .abort_on_cancel(true),
    );
    let client = app.test_client();

    cancel_started_request(&client, &state.started).await;

    let mut retry = None;
    for _ in 0..100 {
        tokio::task::yield_now().await;
        let response = client
            .post("/cancel")
            .header("Idempotency-Key", "cancel")
            .body("payload")
            .send()
            .await
            .unwrap();
        match response.status() {
            StatusCode::CONFLICT => {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            StatusCode::OK => {
                retry = Some(response);
                break;
            }
            other => panic!(
                "unexpected status {other}: {}",
                String::from_utf8_lossy(response.body())
            ),
        }
    }
    let retry = retry.expect("cancelled claim was not released");
    assert_eq!(retry.body(), b"value-1");
    assert_eq!(retry.header_str("idempotent-replayed"), None);
    assert_eq!(state.calls.load(Ordering::SeqCst), 2);
}
