#![cfg(feature = "response-cache")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use http::{HeaderValue, StatusCode, header};
use keldstone::{App, Ctx, Response, ResponseCache, ResponseCacheConfig};

use support::{TestServer, send};

mod support;

type Counter = Arc<AtomicUsize>;

async fn item(ctx: Ctx<(), Counter>) -> Response {
    let count = ctx.state().fetch_add(1, Ordering::SeqCst);
    Response::full(StatusCode::OK, format!("value-{count}").into_bytes())
}

async fn varying(ctx: Ctx<(), Counter>) -> Response {
    let count = ctx.state().fetch_add(1, Ordering::SeqCst);
    Response::full(StatusCode::OK, format!("value-{count}").into_bytes())
        .with_header(header::VARY, HeaderValue::from_static("Accept-Encoding"))
}

async fn cookie_item(ctx: Ctx<(), Counter>) -> Response {
    let count = ctx.state().fetch_add(1, Ordering::SeqCst);
    Response::full(StatusCode::OK, format!("value-{count}").into_bytes()).with_header(
        header::SET_COOKIE,
        HeaderValue::from_static("session=abc; Path=/"),
    )
}

#[tokio::test]
async fn caches_get_replays_etag_and_respects_if_none_match() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(ResponseCache::new(
        ResponseCacheConfig::new(Duration::from_secs(30)),
    ));
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let first = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(first.status, 200);
    assert_eq!(first.body, b"value-0");
    let etag = first.header("etag").expect("generated ETag").to_owned();
    assert!(etag.starts_with("W/\""));

    let conditional = send(
        server.addr,
        "GET",
        "/item",
        &[("If-None-Match", etag.as_str())],
        b"",
    )
    .await;
    assert_eq!(conditional.status, 304);
    assert_eq!(conditional.body, b"");
    assert_eq!(conditional.header("etag"), Some(etag.as_str()));

    let hit = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(hit.status, 200);
    assert_eq!(hit.body, b"value-0");
    assert_eq!(hit.header("age"), Some("0"));
    server.stop().await;
}

#[tokio::test]
async fn authenticated_requests_bypass_the_cache_by_default() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(ResponseCache::new(
        ResponseCacheConfig::new(Duration::from_secs(30)),
    ));
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let first = send(
        server.addr,
        "GET",
        "/item",
        &[("Authorization", "Bearer secret")],
        b"",
    )
    .await;
    let second = send(
        server.addr,
        "GET",
        "/item",
        &[("Authorization", "Bearer secret")],
        b"",
    )
    .await;
    assert_eq!(first.body, b"value-0");
    assert_eq!(second.body, b"value-1");
    server.stop().await;
}

#[tokio::test]
async fn vary_headers_partition_cache_entries() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(ResponseCache::new(
        ResponseCacheConfig::new(Duration::from_secs(30)).vary_headers([header::ACCEPT_ENCODING]),
    ));
    app.get("/item").input::<()>().handle(varying).unwrap();
    let server = TestServer::start(app).await;

    let first = send(
        server.addr,
        "GET",
        "/item",
        &[("Accept-Encoding", "gzip")],
        b"",
    )
    .await;
    let second = send(
        server.addr,
        "GET",
        "/item",
        &[("Accept-Encoding", "br")],
        b"",
    )
    .await;
    let third = send(
        server.addr,
        "GET",
        "/item",
        &[("Accept-Encoding", "gzip")],
        b"",
    )
    .await;
    assert_eq!(first.body, b"value-0");
    assert_eq!(second.body, b"value-1");
    assert_eq!(third.body, b"value-0");
    server.stop().await;
}

#[tokio::test]
async fn set_cookie_and_expired_entries_are_not_replayed() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(ResponseCache::new(
        ResponseCacheConfig::new(Duration::from_millis(20)),
    ));
    app.get("/cookie")
        .input::<()>()
        .handle(cookie_item)
        .unwrap();
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let first = send(server.addr, "GET", "/cookie", &[], b"").await;
    let second = send(server.addr, "GET", "/cookie", &[], b"").await;
    assert_eq!(first.body, b"value-0");
    assert_eq!(second.body, b"value-1");

    let first = send(server.addr, "GET", "/item", &[], b"").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let second = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(first.body, b"value-2");
    assert_eq!(second.body, b"value-3");
    server.stop().await;
}
