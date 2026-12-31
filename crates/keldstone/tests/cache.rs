#![cfg(feature = "response-cache")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use keldstone::{
    App, CachedResponse, CompressionConfig, Ctx, MemoryResponseCacheStore, Response, ResponseCache,
    ResponseCacheConfig, ResponseCacheStore,
};
#[cfg(feature = "authorization")]
use keldstone::{Middleware, NextHttp, Principal, RequestContext, ResponseFuture};
use keldstone_clock::{Clock, ManualClock};

use support::{TestServer, send};

mod support;

type Counter = Arc<AtomicUsize>;

async fn item(ctx: Ctx<(), Counter>) -> Response {
    let count = ctx.state().fetch_add(1, Ordering::SeqCst);
    Response::full(StatusCode::OK, format!("value-{count}").into_bytes())
}

async fn compressed_item(ctx: Ctx<(), Counter>) -> Response {
    let count = ctx.state().fetch_add(1, Ordering::SeqCst);
    Response::full(
        StatusCode::OK,
        format!("value-{count} {}", "compress me ".repeat(200)).into_bytes(),
    )
    .with_header(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))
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
async fn head_after_cached_get_reports_the_get_length_without_a_body() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(ResponseCache::new(
        ResponseCacheConfig::new(Duration::from_secs(30)),
    ));
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let get = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(get.body, b"value-0");
    let content_length = get
        .header("content-length")
        .expect("GET content length")
        .to_owned();
    let etag = get.header("etag").expect("GET ETag").to_owned();

    let head = send(server.addr, "HEAD", "/item", &[], b"").await;
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    assert_eq!(
        head.header("content-length"),
        Some(content_length.as_str()),
        "HEAD must advertise the cached GET representation length"
    );
    assert_eq!(head.header("etag"), Some(etag.as_str()));
    assert_eq!(head.header("age"), Some("0"));

    // The HEAD cache hit must not have replaced the cached GET entry.
    let cached = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(cached.body, b"value-0");
    assert_eq!(
        cached.header("content-length"),
        Some(content_length.as_str())
    );
    server.stop().await;
}

#[tokio::test]
async fn head_after_cached_compressed_get_preserves_encoding_and_length() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0)))
        .layer(ResponseCache::new(ResponseCacheConfig::new(
            Duration::from_secs(30),
        )))
        .with_compression(CompressionConfig::new().min_size(0));
    app.get("/item")
        .input::<()>()
        .handle(compressed_item)
        .unwrap();
    let server = TestServer::start(app).await;

    let headers = [("Accept-Encoding", "gzip")];
    let get = send(server.addr, "GET", "/item", &headers, b"").await;
    assert_eq!(get.status, 200);
    assert_eq!(get.header("content-encoding"), Some("gzip"));
    assert_eq!(get.header("vary"), Some("Accept-Encoding"));
    assert_eq!(get.header("content-type"), Some("text/plain"));
    let content_length = get
        .header("content-length")
        .expect("GET content length")
        .to_owned();
    let etag = get.header("etag").expect("GET ETag").to_owned();

    let head = send(server.addr, "HEAD", "/item", &headers, b"").await;
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    assert_eq!(
        head.header("content-length"),
        Some(content_length.as_str()),
        "HEAD must advertise the compressed GET representation length"
    );
    assert_eq!(head.header("content-encoding"), Some("gzip"));
    assert_eq!(head.header("vary"), Some("Accept-Encoding"));
    assert_eq!(head.header("content-type"), Some("text/plain"));
    assert_eq!(head.header("etag"), Some(etag.as_str()));
    assert_eq!(head.header("age"), Some("0"));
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

#[tokio::test]
async fn api_key_requests_bypass_the_cache_by_default_and_anonymous_requests_still_cache() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(ResponseCache::new(
        ResponseCacheConfig::new(Duration::from_secs(30)),
    ));
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let anonymous = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(anonymous.body, b"value-0");
    let anonymous_hit = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(anonymous_hit.body, b"value-0");

    for key in ["key-a", "key-a", "key-b", "key-a"] {
        let response = send(server.addr, "GET", "/item", &[("x-api-key", key)], b"").await;
        assert_ne!(
            response.body, b"value-0",
            "API-key request must not read the anonymous or another key's entry"
        );
    }
    let anonymous_still_cached = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(anonymous_still_cached.body, b"value-0");
    server.stop().await;
}

#[tokio::test]
async fn api_key_values_partition_the_cache_when_authenticated_caching_is_enabled() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(ResponseCache::new(
        ResponseCacheConfig::new(Duration::from_secs(30)).cache_authenticated(true),
    ));
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let first_a = send(server.addr, "GET", "/item", &[("x-api-key", "key-a")], b"").await;
    assert_eq!(first_a.body, b"value-0");
    let second_a = send(server.addr, "GET", "/item", &[("x-api-key", "key-a")], b"").await;
    assert_eq!(second_a.body, b"value-0");

    let first_b = send(server.addr, "GET", "/item", &[("x-api-key", "key-b")], b"").await;
    assert_eq!(
        first_b.body, b"value-1",
        "the second key must never receive the first key's cached response"
    );
    let second_b = send(server.addr, "GET", "/item", &[("x-api-key", "key-b")], b"").await;
    assert_eq!(second_b.body, b"value-1");

    let cached_a = send(server.addr, "GET", "/item", &[("x-api-key", "key-a")], b"").await;
    assert_eq!(cached_a.body, b"value-0");
    server.stop().await;
}

#[tokio::test]
async fn configured_credential_headers_bypass_the_cache_by_default() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(ResponseCache::new(
        ResponseCacheConfig::new(Duration::from_secs(30))
            .credential_headers([http::HeaderName::from_static("x-tenant-token")]),
    ));
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let first = send(
        server.addr,
        "GET",
        "/item",
        &[("x-tenant-token", "token-a")],
        b"",
    )
    .await;
    let second = send(
        server.addr,
        "GET",
        "/item",
        &[("x-tenant-token", "token-a")],
        b"",
    )
    .await;
    assert_eq!(first.body, b"value-0");
    assert_eq!(second.body, b"value-1");
    server.stop().await;
}

#[tokio::test]
async fn configured_credential_header_values_partition_authenticated_cache() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0))).layer(ResponseCache::new(
        ResponseCacheConfig::new(Duration::from_secs(30))
            .cache_authenticated(true)
            .credential_headers([http::HeaderName::from_static("x-tenant-token")]),
    ));
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let first_a = send(
        server.addr,
        "GET",
        "/item",
        &[("x-tenant-token", "token-a")],
        b"",
    )
    .await;
    assert_eq!(first_a.body, b"value-0");
    let hit_a = send(
        server.addr,
        "GET",
        "/item",
        &[("x-tenant-token", "token-a")],
        b"",
    )
    .await;
    assert_eq!(hit_a.body, b"value-0");
    let first_b = send(
        server.addr,
        "GET",
        "/item",
        &[("x-tenant-token", "token-b")],
        b"",
    )
    .await;
    assert_eq!(
        first_b.body, b"value-1",
        "a different configured credential must not share the cached response"
    );
    server.stop().await;
}

#[cfg(feature = "authorization")]
struct PrincipalInjector;

#[cfg(feature = "authorization")]
impl<S> Middleware<S> for PrincipalInjector
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let user = ctx
                .headers()
                .get("x-test-user")
                .and_then(|value| std::str::from_utf8(value).ok())
                .map(str::to_owned);
            if let Some(user) = user {
                ctx.extensions_mut().insert(Principal::new(user));
            }
            next.run(ctx).await
        })
    }
}

#[cfg(feature = "authorization")]
#[tokio::test]
async fn principal_requests_bypass_the_cache_by_default() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0)))
        .layer(PrincipalInjector)
        .layer(ResponseCache::new(ResponseCacheConfig::new(
            Duration::from_secs(30),
        )));
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let alice = send(
        server.addr,
        "GET",
        "/item",
        &[("x-test-user", "alice")],
        b"",
    )
    .await;
    let alice_again = send(
        server.addr,
        "GET",
        "/item",
        &[("x-test-user", "alice")],
        b"",
    )
    .await;
    assert_eq!(alice.body, b"value-0");
    assert_eq!(alice_again.body, b"value-1");

    let anonymous = send(server.addr, "GET", "/item", &[], b"").await;
    let anonymous_hit = send(server.addr, "GET", "/item", &[], b"").await;
    assert_eq!(anonymous.body, b"value-2");
    assert_eq!(anonymous_hit.body, b"value-2");
    server.stop().await;
}

#[cfg(feature = "authorization")]
#[tokio::test]
async fn principal_values_partition_the_cache_when_authenticated_caching_is_enabled() {
    let mut app = App::new(Arc::new(AtomicUsize::new(0)))
        .layer(PrincipalInjector)
        .layer(ResponseCache::new(
            ResponseCacheConfig::new(Duration::from_secs(30)).cache_authenticated(true),
        ));
    app.get("/item").input::<()>().handle(item).unwrap();
    let server = TestServer::start(app).await;

    let alice = send(
        server.addr,
        "GET",
        "/item",
        &[("x-test-user", "alice")],
        b"",
    )
    .await;
    assert_eq!(alice.body, b"value-0");
    let alice_hit = send(
        server.addr,
        "GET",
        "/item",
        &[("x-test-user", "alice")],
        b"",
    )
    .await;
    assert_eq!(alice_hit.body, b"value-0");

    let bob = send(server.addr, "GET", "/item", &[("x-test-user", "bob")], b"").await;
    assert_eq!(
        bob.body, b"value-1",
        "a different principal must not receive alice's cached response"
    );
    server.stop().await;
}
