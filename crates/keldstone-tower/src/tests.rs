use std::collections::VecDeque;
use std::convert::Infallible;
use std::future::{pending, poll_fn, ready};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use crate::{BridgeLimits, KeldstoneService, TowerMiddleware, TowerRoute};
use bytes::Bytes;
use http::header::{HeaderName, HeaderValue};
use http::{Method, Request as HttpRequest, Response as HttpResponse, StatusCode};
use http_body::{Body, Frame};
use http_body_util::Full;
use keldstone::{App, RawCtx, Response};
use tokio::sync::Notify;
use tower::{Service, service_fn};

fn echo_service() -> impl Service<
    HttpRequest<Full<Bytes>>,
    Response = HttpResponse<Full<Bytes>>,
    Error = Infallible,
    Future: Send,
> + Clone
+ Send
+ Sync
+ 'static {
    service_fn(|request: HttpRequest<Full<Bytes>>| async move {
        let method = request.method().as_str().to_owned();
        let path = request.uri().path().to_owned();
        let query = request.uri().query().unwrap_or_default().to_owned();
        let seen_header = request
            .headers()
            .get("x-test")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let body = request.into_body().into_inner().unwrap_or_default();

        let mut response = HttpResponse::builder()
            .status(StatusCode::CREATED)
            .body(Full::new(body))
            .expect("valid response");
        let headers = response.headers_mut();
        headers.insert(
            "x-seen-method",
            HeaderValue::from_str(&method).expect("valid method"),
        );
        headers.insert(
            "x-seen-path",
            HeaderValue::from_str(&path).expect("valid path"),
        );
        headers.insert(
            "x-seen-query",
            HeaderValue::from_str(&query).expect("valid query"),
        );
        headers.insert(
            "x-seen-header",
            HeaderValue::from_str(&seen_header).expect("valid header"),
        );
        headers.append("x-upstream", HeaderValue::from_static("first"));
        headers.append("x-upstream", HeaderValue::from_static("second"));
        Ok::<_, Infallible>(response)
    })
}

#[test]
fn bridge_limits_are_bounded_by_default_and_configurable() {
    let defaults = BridgeLimits::default();
    assert_eq!(defaults.max_request_body(), 1024 * 1024);
    assert_eq!(defaults.max_response_body(), 1024 * 1024);

    let configured = BridgeLimits::new()
        .with_max_request_body(12)
        .with_max_response_body(34);
    assert_eq!(configured.max_request_body(), 12);
    assert_eq!(configured.max_response_body(), 34);

    let zero = BridgeLimits::new()
        .with_max_request_body(0)
        .with_max_response_body(0);
    assert_eq!(zero.max_request_body(), 0);
    assert_eq!(zero.max_response_body(), 0);
}

#[tokio::test]
async fn forward_preserves_status_headers_and_buffered_request() {
    let mut app = App::new(());
    app.post("/mounted/{*rest}")
        .handle_raw(TowerRoute::new(echo_service()))
        .expect("route registration");
    let client = app.test_client();

    let response = client
        .post("/mounted/items?page=2&q=a%20b")
        .header("x-test", "yes")
        .body(b"payload".to_vec())
        .send()
        .await
        .expect("request");

    response.assert_status(StatusCode::CREATED);
    assert_eq!(response.text().expect("text body"), "payload");
    assert_eq!(
        response
            .header("x-seen-method")
            .and_then(|v| v.to_str().ok()),
        Some("POST")
    );
    assert_eq!(
        response.header("x-seen-path").and_then(|v| v.to_str().ok()),
        Some("/mounted/items")
    );
    assert_eq!(
        response
            .header("x-seen-query")
            .and_then(|v| v.to_str().ok()),
        Some("page=2&q=a%20b")
    );
    assert_eq!(
        response
            .header("x-seen-header")
            .and_then(|v| v.to_str().ok()),
        Some("yes")
    );
    let upstream_values: Vec<&str> = response
        .headers()
        .iter()
        .filter(|(name, _)| name.as_str() == "x-upstream")
        .filter_map(|(_, value)| value.to_str().ok())
        .collect();
    assert_eq!(upstream_values, ["first", "second"]);
}

#[tokio::test]
async fn middleware_mounts_a_tower_service_and_short_circuits() {
    let mut app = App::new(());
    app.get("/keldstone")
        .handle_raw(|_ctx: RawCtx<()>| async { Response::full(StatusCode::OK, "keldstone") })
        .expect("route registration");
    let app = app.layer(TowerMiddleware::new(echo_service()));
    let client = app.test_client();

    let response = client
        .post("/keldstone?x=1")
        .header("x-test", "yes")
        .body(b"body".to_vec())
        .send()
        .await
        .expect("request");

    response.assert_status(StatusCode::CREATED);
    assert_eq!(response.text().expect("text body"), "body");
    assert_eq!(
        response
            .header("x-seen-method")
            .and_then(|v| v.to_str().ok()),
        Some("POST")
    );
    assert_eq!(
        response.header("x-seen-path").and_then(|v| v.to_str().ok()),
        Some("/keldstone")
    );
    assert_eq!(
        response
            .header("x-seen-query")
            .and_then(|v| v.to_str().ok()),
        Some("x=1")
    );
}

#[tokio::test]
async fn forward_maps_service_errors_without_leaking_details() {
    let upstream = service_fn(|_request: HttpRequest<Full<Bytes>>| async move {
        Err::<HttpResponse<Full<Bytes>>, std::io::Error>(std::io::Error::other(
            "upstream secret token",
        ))
    });
    let mut app = App::new(());
    app.get("/error")
        .handle_raw(TowerRoute::new(upstream))
        .expect("route registration");
    let client = app.test_client();

    let response = client.get("/error").send().await.expect("request");
    response.assert_status(StatusCode::BAD_GATEWAY);
    response.assert_header("content-type", "application/problem+json");
    assert!(response.text().expect("text body").contains("Bad Gateway"));
    assert!(!response.text().expect("text body").contains("secret token"));
}

#[tokio::test]
async fn forward_maps_readiness_errors_without_leaking_details() {
    let mut app = App::new(());
    app.get("/error")
        .handle_raw(TowerRoute::new(NotReadyService))
        .expect("route registration");
    let client = app.test_client();

    let response = client.get("/error").send().await.expect("request");
    response.assert_status(StatusCode::BAD_GATEWAY);
    assert!(
        !response
            .text()
            .expect("text body")
            .contains("readiness secret")
    );
}

#[tokio::test]
async fn forward_maps_response_body_errors_without_leaking_details() {
    let upstream = service_fn(|_request: HttpRequest<Full<Bytes>>| async move {
        Ok::<_, Infallible>(HttpResponse::new(FailingBody))
    });
    let mut app = App::new(());
    app.get("/error")
        .handle_raw(TowerRoute::new(upstream))
        .expect("route registration");
    let client = app.test_client();

    let response = client.get("/error").send().await.expect("request");
    response.assert_status(StatusCode::BAD_GATEWAY);
    assert!(
        !response
            .text()
            .expect("text body")
            .contains("upstream body secret")
    );
}

#[tokio::test]
async fn forward_collects_streamed_response_bodies_and_enforces_the_limit() {
    let upstream = service_fn(|_request: HttpRequest<Full<Bytes>>| async move {
        let mut response = HttpResponse::new(ChunksBody {
            chunks: VecDeque::from([Bytes::from_static(b"abc"), Bytes::from_static(b"def")]),
        });
        *response.status_mut() = StatusCode::ACCEPTED;
        response
            .headers_mut()
            .insert("x-upstream", HeaderValue::from_static("kept"));
        Ok::<_, Infallible>(response)
    });
    let mut app = App::new(());
    app.get("/stream-ok")
        .handle_raw(TowerRoute::new(upstream))
        .expect("route registration");
    app.get("/stream-limited")
        .handle_raw(TowerRoute::new(upstream).max_response_body(5))
        .expect("route registration");
    let client = app.test_client();

    let response = client.get("/stream-ok").send().await.expect("request");
    response.assert_status(StatusCode::ACCEPTED);
    response.assert_header("x-upstream", "kept");
    assert_eq!(response.text().expect("text body"), "abcdef");

    let response = client.get("/stream-limited").send().await.expect("request");
    response.assert_status(StatusCode::BAD_GATEWAY);
    assert!(response.header("x-upstream").is_none());
    assert!(!response.text().expect("text body").contains("abcdef"));
}

#[tokio::test]
async fn forward_rejects_request_bodies_above_the_limit() {
    let calls = Arc::new(AtomicUsize::new(0));
    let service_calls = Arc::clone(&calls);
    let upstream = service_fn(move |_request: HttpRequest<Full<Bytes>>| {
        let service_calls = Arc::clone(&service_calls);
        async move {
            service_calls.fetch_add(1, Ordering::SeqCst);
            Ok::<_, Infallible>(HttpResponse::new(Full::new(Bytes::from_static(b"ok"))))
        }
    });
    let route = TowerRoute::new(upstream).with_limits(
        BridgeLimits::new()
            .with_max_request_body(4)
            .with_max_response_body(16),
    );
    assert_eq!(route.limits().max_request_body(), 4);
    let mut app = App::new(());
    app.post("/limited")
        .handle_raw(route)
        .expect("route registration");
    let client = app.test_client();

    let response = client
        .post("/limited")
        .body(b"12345".to_vec())
        .send()
        .await
        .expect("request");
    response.assert_status(StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let response = client
        .post("/limited")
        .body(b"1234".to_vec())
        .send()
        .await
        .expect("request");
    response.assert_status(StatusCode::OK);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn reverse_service_preserves_buffered_request_and_response() {
    let mut app = App::new(());
    app.post("/echo")
        .handle_raw(reverse_echo_handler)
        .expect("route registration");
    let mut service = KeldstoneService::new(app);

    let request = HttpRequest::builder()
        .method(Method::POST)
        .uri("/echo?page=2")
        .version(http::Version::HTTP_10)
        .header("x-test", "yes")
        .body(Full::new(Bytes::from_static(b"hello")))
        .expect("valid request");
    wait_ready::<HttpRequest<Full<Bytes>>, _>(&mut service).await;
    let response = service.call(request).await.expect("infallible");

    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(header(&response, "x-seen-method"), Some("POST"));
    assert_eq!(header(&response, "x-seen-path"), Some("/echo"));
    assert_eq!(header(&response, "x-seen-query"), Some("page=2"));
    assert_eq!(header(&response, "x-seen-header"), Some("yes"));
    assert_eq!(header(&response, "x-seen-version"), Some("HTTP/1.0"));
    assert_eq!(
        response.into_body().into_inner().unwrap_or_default(),
        Bytes::from_static(b"hello")
    );
}

#[tokio::test]
async fn reverse_service_rejects_request_bodies_above_the_limit() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = App::new(Arc::clone(&calls));
    app.post("/count")
        .handle_raw(|ctx: RawCtx<Arc<AtomicUsize>>| async move {
            ctx.state().fetch_add(1, Ordering::SeqCst);
            Response::empty(StatusCode::NO_CONTENT)
        })
        .expect("route registration");
    let mut service = KeldstoneService::new(app).max_request_body(4);

    let request = HttpRequest::builder()
        .method(Method::POST)
        .uri("/count")
        .body(Full::new(Bytes::from_static(b"12345")))
        .expect("valid request");
    wait_ready::<HttpRequest<Full<Bytes>>, _>(&mut service).await;
    let response = service.call(request).await.expect("infallible");
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let request = HttpRequest::builder()
        .method(Method::POST)
        .uri("/count")
        .body(Full::new(Bytes::from_static(b"1234")))
        .expect("valid request");
    let response = service.call(request).await.expect("infallible");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn reverse_service_rejects_response_bodies_above_the_limit() {
    let mut app = App::new(());
    app.get("/big")
        .handle_raw(|_ctx: RawCtx<()>| async {
            Response::full(StatusCode::OK, "12345").with_header(
                HeaderName::from_static("x-app"),
                HeaderValue::from_static("secret"),
            )
        })
        .expect("route registration");
    let mut service = KeldstoneService::new(app).max_response_body(4);

    let request = HttpRequest::builder()
        .uri("/big")
        .body(Full::new(Bytes::new()))
        .expect("valid request");
    wait_ready::<HttpRequest<Full<Bytes>>, _>(&mut service).await;
    let response = service.call(request).await.expect("infallible");
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(response.headers().get("x-app").is_none());
    let body = response.into_body().into_inner().unwrap_or_default();
    assert!(!String::from_utf8_lossy(&body).contains("12345"));
}

#[tokio::test]
async fn dropping_forward_future_drops_the_tower_service_future() {
    let dropped = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let service_dropped = Arc::clone(&dropped);
    let service_notify = Arc::clone(&notify);
    let upstream = service_fn(move |_request: HttpRequest<Full<Bytes>>| {
        let dropped = Arc::clone(&service_dropped);
        let notify = Arc::clone(&service_notify);
        async move {
            let _guard = DropSignal { dropped, notify };
            pending::<Result<HttpResponse<Full<Bytes>>, Infallible>>().await
        }
    });
    let mut app = App::new(());
    app.get("/hang")
        .handle_raw(TowerRoute::new(upstream))
        .expect("route registration");
    let client = app.test_client();

    let mut request = Box::pin(client.get("/hang").send());
    let result = tokio::time::timeout(Duration::from_millis(50), &mut request).await;
    assert!(result.is_err(), "request should still be pending");
    assert!(!dropped.load(Ordering::SeqCst));
    drop(request);
    tokio::time::timeout(Duration::from_secs(1), notify.notified())
        .await
        .expect("Tower service future was not dropped");
    assert!(dropped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn dropping_reverse_future_drops_the_keldstone_handler_future() {
    let dropped = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let handler_dropped = Arc::clone(&dropped);
    let handler_notify = Arc::clone(&notify);
    let mut app = App::new(());
    app.get("/hang")
        .handle_raw(move |_ctx: RawCtx<()>| {
            let dropped = Arc::clone(&handler_dropped);
            let notify = Arc::clone(&handler_notify);
            async move {
                let _guard = DropSignal { dropped, notify };
                pending::<Response>().await
            }
        })
        .expect("route registration");
    let mut service = KeldstoneService::new(app);

    let request = HttpRequest::builder()
        .uri("/hang")
        .body(Full::new(Bytes::new()))
        .expect("valid request");
    let mut future = Box::pin(service.call(request));
    let result = tokio::time::timeout(Duration::from_millis(50), &mut future).await;
    assert!(result.is_err(), "request should still be pending");
    assert!(!dropped.load(Ordering::SeqCst));
    drop(future);
    tokio::time::timeout(Duration::from_secs(1), notify.notified())
        .await
        .expect("Keldstone handler future was not dropped");
    assert!(dropped.load(Ordering::SeqCst));
}

async fn reverse_echo_handler(ctx: RawCtx<()>) -> Response {
    let request = ctx.request;
    let mut response = Response::full(StatusCode::CREATED, request.body);
    let values = [
        ("x-seen-method", request.method.as_str().to_owned()),
        ("x-seen-path", request.path.clone()),
        ("x-seen-query", request.query.clone().unwrap_or_default()),
        (
            "x-seen-header",
            request
                .headers
                .get("x-test")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned(),
        ),
        ("x-seen-version", request.version.as_str().to_owned()),
    ];
    for (name, value) in values {
        response.headers_mut().append(
            HeaderName::from_static(name),
            HeaderValue::from_str(&value).expect("valid header"),
        );
    }
    response
}

fn header<'a>(response: &'a HttpResponse<Full<Bytes>>, name: &str) -> Option<&'a str> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
}

async fn wait_ready<Req, S>(service: &mut S)
where
    S: Service<Req>,
{
    assert!(
        poll_fn(|cx| service.poll_ready(cx)).await.is_ok(),
        "service should be ready"
    );
}

struct DropSignal {
    dropped: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl Drop for DropSignal {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }
}

#[derive(Clone)]
struct NotReadyService;

impl Service<HttpRequest<Full<Bytes>>> for NotReadyService {
    type Response = HttpResponse<Full<Bytes>>;
    type Error = std::io::Error;
    type Future = std::future::Ready<Result<Self::Response, Self::Error>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Err(std::io::Error::other("readiness secret")))
    }

    fn call(&mut self, _request: HttpRequest<Full<Bytes>>) -> Self::Future {
        ready(Err(std::io::Error::other("call should not run")))
    }
}

struct FailingBody;

impl Body for FailingBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Poll::Ready(Some(Err(std::io::Error::other("upstream body secret"))))
    }
}

struct ChunksBody {
    chunks: VecDeque<Bytes>,
}

impl Body for ChunksBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        Poll::Ready(this.chunks.pop_front().map(|chunk| Ok(Frame::data(chunk))))
    }
}
