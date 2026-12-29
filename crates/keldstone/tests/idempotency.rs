#![cfg(feature = "idempotency")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use http::{HeaderValue, StatusCode, header};
use keldstone::{App, Ctx, Idempotency, IdempotencyConfig, Response};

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
