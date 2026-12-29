#![cfg(feature = "in-process")]

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use http::{HeaderName, HeaderValue, Method, StatusCode, header};
use keldstone::{
    App, Ctx, InProcessError, InProcessRequest, Json, JsonSchema, Layer, Next, ProblemDetails,
    RawCtx, RequestIdConfig, Response, ResponseBody, ResponseFuture,
};
use serde::Serialize;

struct AppState {
    label: &'static str,
    polls: Arc<AtomicUsize>,
}

struct AuthUser(&'static str);
struct LayerMarker(&'static str);

struct MarkerLayer;

impl<C, S> Layer<C, S> for MarkerLayer
where
    C: Send + 'static,
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, mut ctx: Ctx<C, S>, next: Next<'a, C, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            ctx.extensions_mut().insert(LayerMarker("from-layer"));
            next.run(ctx).await
        })
    }
}

async fn require_auth(mut ctx: Ctx<(), AppState>) -> Result<Ctx<(), AppState>, ProblemDetails> {
    let raw = ctx.raw_request().expect("raw request is enabled");
    let key = raw
        .headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok());
    if key != Some("secret") {
        return Err(ProblemDetails::new(
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
        ));
    }
    ctx.extensions_mut().insert(AuthUser("admin"));
    Ok(ctx)
}

#[derive(Serialize, JsonSchema)]
struct GuardedView {
    user: &'static str,
    layer: &'static str,
    label: &'static str,
}

async fn guarded(ctx: Ctx<(), AppState>) -> Json<GuardedView> {
    Json(GuardedView {
        user: ctx
            .extensions()
            .get::<AuthUser>()
            .map(|value| value.0)
            .unwrap_or_default(),
        layer: ctx
            .extensions()
            .get::<LayerMarker>()
            .map(|value| value.0)
            .unwrap_or_default(),
        label: ctx.state().label,
    })
}

async fn echo_raw(ctx: RawCtx<AppState>) -> Response {
    let request = &ctx.request;
    let value = serde_json::json!({
        "method": request.method.as_str(),
        "target": request.target,
        "path": request.path,
        "query": request.query,
        "header": request.headers.get("x-test").and_then(|value| value.to_str().ok()),
        "host": request.headers.get("host").and_then(|value| value.to_str().ok()),
        "body": String::from_utf8_lossy(&request.body),
        "scheme": request.scheme.as_str(),
        "version": request.version.as_str(),
    });
    Response::full(StatusCode::CREATED, serde_json::to_vec(&value).unwrap())
        .with_header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )
        .with_header(
            HeaderName::from_static("x-echo"),
            HeaderValue::from_static("yes"),
        )
}

async fn text(_ctx: Ctx<(), AppState>) -> Response {
    Response::full(StatusCode::CREATED, b"owned-and-borrowed".to_vec())
        .with_header(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))
        .with_header(
            HeaderName::from_static("x-custom"),
            HeaderValue::from_static("kept"),
        )
}

async fn with_trailers(_ctx: Ctx<(), AppState>) -> Response {
    Response::full(StatusCode::OK, b"trailer-body".to_vec()).with_trailer(
        HeaderName::from_static("x-trailer"),
        HeaderValue::from_static("after-body"),
    )
}

async fn stream_handler(_ctx: Ctx<(), AppState>) -> Response {
    Response::new(
        StatusCode::OK,
        ResponseBody::stream(stream::iter([
            Ok::<Bytes, io::Error>(Bytes::from_static(b"hello ")),
            Ok(Bytes::from_static(b"world")),
        ])),
    )
}

async fn large_full(_ctx: Ctx<(), AppState>) -> Response {
    Response::new(StatusCode::OK, Bytes::from_static(b"0123456789"))
}

async fn counted_stream(ctx: Ctx<(), AppState>) -> Response {
    let polls = Arc::clone(&ctx.state().polls);
    let stream = stream::iter([
        Ok::<Bytes, io::Error>(Bytes::from_static(b"hello")),
        Ok(Bytes::from_static(b"world")),
    ])
    .inspect(move |_| {
        polls.fetch_add(1, Ordering::SeqCst);
    });
    Response::new(StatusCode::OK, ResponseBody::stream(stream))
}

async fn stream_error(_ctx: Ctx<(), AppState>) -> Response {
    Response::new(
        StatusCode::OK,
        ResponseBody::stream(stream::iter([
            Ok::<Bytes, io::Error>(Bytes::from_static(b"prefix")),
            Err(io::Error::other("stream failure")),
        ])),
    )
}

fn build_app() -> App<AppState> {
    build_app_with_polls().0
}

fn build_app_with_polls() -> (App<AppState>, Arc<AtomicUsize>) {
    let polls = Arc::new(AtomicUsize::new(0));
    let mut app = App::new(AppState {
        label: "state",
        polls: Arc::clone(&polls),
    })
    .with_request_id(RequestIdConfig::new());
    app.get("/guarded")
        .input::<()>()
        .with_raw_request()
        .layer(MarkerLayer)
        .guard(require_auth)
        .handle(guarded)
        .unwrap();
    app.post("/echo/{id}").handle_raw(echo_raw).unwrap();
    app.get("/text").input::<()>().handle(text).unwrap();
    app.get("/trailers")
        .input::<()>()
        .handle(with_trailers)
        .unwrap();
    app.get("/stream")
        .input::<()>()
        .handle(stream_handler)
        .unwrap();
    app.get("/large").input::<()>().handle(large_full).unwrap();
    app.get("/counted-stream")
        .input::<()>()
        .handle(counted_stream)
        .unwrap();
    app.get("/stream-error")
        .input::<()>()
        .handle(stream_error)
        .unwrap();
    (app, polls)
}

#[tokio::test]
async fn invokes_the_full_middleware_guard_and_extension_pipeline() {
    let client = build_app().in_process_client();

    let response = client.get("/guarded").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let response = client
        .get("/guarded")
        .header("x-api-key", "secret")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.header("x-request-id").is_some());
    let body: serde_json::Value = response.json().unwrap();
    assert_eq!(body["user"], "admin");
    assert_eq!(body["layer"], "from-layer");
    assert_eq!(body["label"], "state");
}

#[tokio::test]
async fn preserves_method_target_headers_and_body() {
    let client = build_app().in_process_client();
    let response = client
        .post("/echo/42?q=1")
        .header("x-test", " present ")
        .header("host", "in.process")
        .body(b"payload".to_vec())
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response
            .header("x-echo")
            .and_then(|value| value.to_str().ok()),
        Some("yes")
    );
    let body: serde_json::Value = response.json().unwrap();
    assert_eq!(body["method"], "POST");
    assert_eq!(body["target"], "/echo/42?q=1");
    assert_eq!(body["path"], "/echo/42");
    assert_eq!(body["query"], "q=1");
    assert_eq!(body["header"], "present");
    assert_eq!(body["host"], "in.process");
    assert_eq!(body["body"], "payload");
    assert_eq!(body["scheme"], "http");
    assert_eq!(body["version"], "HTTP/1.1");
}

#[tokio::test]
async fn returns_borrowed_and_owned_bodies_with_status_headers_and_trailers() {
    let client = build_app().in_process_client();
    let response = client.get("/text").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response
            .header("x-custom")
            .and_then(|value| value.to_str().ok()),
        Some("kept")
    );
    assert_eq!(response.body(), b"owned-and-borrowed");
    assert_eq!(response.text().unwrap(), "owned-and-borrowed");
    assert_eq!(response.into_body(), b"owned-and-borrowed");

    let response = client.get("/trailers").send().await.unwrap();
    assert_eq!(
        response
            .trailers()
            .get("x-trailer")
            .and_then(|value| value.to_str().ok()),
        Some("after-body")
    );
    assert_eq!(response.body(), b"trailer-body");
}

#[tokio::test]
async fn collects_streaming_responses_and_bounds_them() {
    let client = build_app().in_process_client();
    let response = client.get("/stream").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.body(), b"hello world");

    let bounded = build_app()
        .in_process_client()
        .with_max_response_body_bytes(4);
    let error = bounded.get("/stream").send().await.unwrap_err();
    assert!(matches!(error, InProcessError::BodyTooLarge { limit: 4 }));

    let error = bounded.get("/large").send().await.unwrap_err();
    assert!(matches!(error, InProcessError::BodyTooLarge { limit: 4 }));
}

#[tokio::test]
async fn stops_collecting_at_the_first_chunk_that_exceeds_the_limit() {
    let (app, polls) = build_app_with_polls();
    let client = app.in_process_client().with_max_response_body_bytes(4);
    let error = client.get("/counted-stream").send().await.unwrap_err();
    assert!(matches!(error, InProcessError::BodyTooLarge { limit: 4 }));
    assert_eq!(polls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn maps_request_and_stream_errors() {
    let client = build_app()
        .in_process_client()
        .with_max_response_body_bytes(1024);

    let error = client.get("not-a-path").send().await.unwrap_err();
    assert!(matches!(error, InProcessError::Request(_)));

    let error = client
        .get("/guarded")
        .header("bad header", "x")
        .send()
        .await
        .unwrap_err();
    assert!(matches!(error, InProcessError::Request(_)));
    assert!(error.to_string().starts_with("request error:"));

    let error = client.get("/stream-error").send().await.unwrap_err();
    assert!(matches!(error, InProcessError::Body(_)));
}

#[tokio::test]
async fn app_invoke_returns_the_raw_streaming_response() {
    let app = build_app();
    let request = InProcessRequest::new(Method::GET, "/stream").unwrap();
    let response = app.invoke(&request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let ResponseBody::Stream(mut stream) = response.into_body() else {
        panic!("in-process invoke should preserve a streaming response body");
    };
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        body.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(body, b"hello world");
}
