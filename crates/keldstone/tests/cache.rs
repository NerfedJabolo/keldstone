#![cfg(feature = "response-cache")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use keldstone::{
    App, CachedResponse, Ctx, MemoryResponseCacheStore, Response, ResponseCache,
    ResponseCacheConfig, ResponseCacheStore,
};
use keldstone_clock::{Clock, ManualClock};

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

async fn directive_item(ctx: Ctx<(), &'static str>) -> Response {
    Response::full(StatusCode::OK, "value")
        .with_header(header::CACHE_CONTROL, HeaderValue::from_static(ctx.state()))
}

fn directive_app(directive: &'static str) -> App<&'static str> {
    let mut app = App::new(directive).layer(ResponseCache::new(ResponseCacheConfig::new(
        Duration::from_secs(60),
    )));
    app.get("/item")
        .input::<()>()
        .handle(directive_item)
        .unwrap();
    app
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

#[tokio::test]
async fn forbidden_response_cache_control_directives_are_not_cached() {
    for directive in [
        "private=\"Set-Cookie\", max-age=60",
        "private=\"Set-Cookie, Authorization\", max-age=60",
        "PRIVATE=\"Set-Cookie\", MAX-AGE=60",
        "private, max-age=60",
        "no-cache=\"Set-Cookie\"",
        "NO-CACHE",
        "no-store",
        "No-Store",
        "max-age=0",
        "Max-Age=0",
        "max-age=\"0\"",
        "max-age=000",
        "s-maxage=0",
        "s-maxage=\"0\", max-age=60",
    ] {
        let server = TestServer::start(directive_app(directive)).await;
        let first = send(server.addr, "GET", "/item", &[], b"").await;
        let second = send(server.addr, "GET", "/item", &[], b"").await;
        assert_eq!(first.body, b"value");
        assert_eq!(
            second.header("age"),
            None,
            "Cache-Control: {directive} must not be shared-cached"
        );
        server.stop().await;
    }
}

#[tokio::test]
async fn ordinary_response_cache_control_directives_remain_cacheable() {
    for directive in [
        "public, max-age=60",
        "max-age=60, s-maxage=3600",
        "public, max-age=\"60\"",
        "immutable, max-age=31536000",
        "must-revalidate, max-age=60",
        "no-transform, max-age=60",
        "stale-while-revalidate=30, max-age=60",
        "public",
    ] {
        let server = TestServer::start(directive_app(directive)).await;
        let first = send(server.addr, "GET", "/item", &[], b"").await;
        let second = send(server.addr, "GET", "/item", &[], b"").await;
        assert_eq!(first.body, b"value");
        assert!(
            second.header("age").is_some(),
            "Cache-Control: {directive} should remain cacheable"
        );
        server.stop().await;
    }
}

#[tokio::test]
async fn request_cache_control_directives_bypass_the_cache() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(ResponseCache::new(
        ResponseCacheConfig::new(Duration::from_secs(60)),
    ));
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let first = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(first.body, b"value-0");

    for directive in ["no-cache=\"Set-Cookie\"", "MAX-AGE=0", "no-store"] {
        let bypass = send(
            server.addr,
            "GET",
            "/item",
            &[("Cache-Control", directive)],
            b"",
        )
        .await;
        assert_ne!(
            bypass.body, b"value-0",
            "Cache-Control: {directive} must bypass the cache"
        );
    }

    let ordinary = send(
        server.addr,
        "GET",
        "/item",
        &[("Cache-Control", "public, max-age=60")],
        b"",
    )
    .await;
    assert_eq!(ordinary.body, b"value-0");
    server.stop().await;
}

#[tokio::test]
async fn injected_clock_controls_memory_cache_store_expiry() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let store = MemoryResponseCacheStore::new(8).with_clock(clock.clone());
    let now = clock.now();
    store
        .put(
            "key",
            CachedResponse {
                status: StatusCode::OK,
                headers: HeaderMap::new(),
                body: Bytes::from_static(b"cached"),
                stored_at: now,
                expires_at: now + Duration::from_secs(10),
            },
        )
        .await;
    assert!(store.get("key").await.is_some());

    clock.advance(Duration::from_secs(9));
    assert!(store.get("key").await.is_some());
    clock.advance(Duration::from_secs(1));
    assert!(store.get("key").await.is_none());
}

#[tokio::test]
async fn injected_clock_controls_cache_ttl_and_age() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(
        ResponseCache::new(ResponseCacheConfig::new(Duration::from_secs(30)))
            .with_clock(clock.clone()),
    );
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let first = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(first.body, b"value-0");

    clock.advance(Duration::from_secs(5));
    let hit = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(hit.body, b"value-0");
    assert_eq!(hit.header("age"), Some("5"));

    clock.advance(Duration::from_secs(25));
    let stale = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(stale.body, b"value-1");
    server.stop().await;
}

#[tokio::test]
async fn cache_clock_rollback_and_far_future_jumps_do_not_panic() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(
        ResponseCache::new(ResponseCacheConfig::new(Duration::from_secs(60)))
            .with_clock(clock.clone()),
    );
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    clock.advance(Duration::from_secs(100));
    let first = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(first.body, b"value-0");

    clock.set_elapsed(Duration::ZERO);
    let rolled_back = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(rolled_back.status, 200);
    assert_eq!(rolled_back.body, b"value-0");
    assert_eq!(rolled_back.header("age"), Some("0"));

    clock.set_elapsed(Duration::from_secs(i64::MAX as u64));
    let future = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(future.status, 200);
    server.stop().await;
}
