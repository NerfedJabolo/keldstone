#![cfg(feature = "idempotency")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use keldstone::{
    App, Ctx, Idempotency, IdempotencyClaim, IdempotencyConfig, IdempotencyResponse,
    IdempotencyStore, MemoryIdempotencyStore, Response,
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
