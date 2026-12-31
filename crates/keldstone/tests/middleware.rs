use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use flate2::read::GzDecoder;
use http::{HeaderName, HeaderValue, Method, StatusCode, header};
use keldstone::{
    App, CompressionConfig, CorsConfig, Ctx, Json, JsonSchema, RawCtx, RequestId, RequestIdConfig,
    Response, ServerConfig, TracingConfig, serve,
};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

#[derive(Serialize, JsonSchema)]
struct Hello {
    message: String,
}

async fn hello(_ctx: Ctx<(), ()>) -> Json<Hello> {
    Json(Hello {
        message: "hello".to_owned(),
    })
}

async fn request_id(ctx: Ctx<(), ()>) -> Response {
    let id = ctx
        .extensions()
        .get::<RequestId>()
        .map(|id| id.as_str().to_owned())
        .unwrap_or_default();
    Response::full(StatusCode::OK, id.into_bytes())
}

async fn raw_request_id(ctx: RawCtx<()>) -> Response {
    let id = ctx
        .extensions()
        .get::<RequestId>()
        .map(|id| id.as_str().to_owned())
        .unwrap_or_default();
    Response::full(StatusCode::OK, id.into_bytes())
}

fn text_response(body: String, content_type: &'static str) -> Response {
    Response::full(StatusCode::OK, body.into_bytes())
        .with_header(header::CONTENT_TYPE, HeaderValue::from_static(content_type))
}

async fn large_text(_ctx: Ctx<(), ()>) -> Response {
    text_response("compress me ".repeat(200), "text/plain; charset=utf-8")
}

async fn binary_octets(_ctx: Ctx<(), ()>) -> Response {
    text_response("x".repeat(4096), "application/octet-stream")
}

async fn small_text(_ctx: Ctx<(), ()>) -> Response {
    text_response("small".to_owned(), "text/plain; charset=utf-8")
}

fn strong_etag_text(status: StatusCode) -> Response {
    Response::full(status, "compress me ".repeat(200).into_bytes())
        .with_header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        )
        .with_header(header::ETAG, HeaderValue::from_static("\"strong-tag\""))
}

async fn etagged_text(_ctx: RawCtx<()>) -> Response {
    strong_etag_text(StatusCode::OK)
}

async fn partial_text(_ctx: RawCtx<()>) -> Response {
    strong_etag_text(StatusCode::PARTIAL_CONTENT).with_header(
        header::CONTENT_RANGE,
        HeaderValue::from_static("bytes 0-2399/5000"),
    )
}

async fn content_range_text(_ctx: RawCtx<()>) -> Response {
    strong_etag_text(StatusCode::OK).with_header(
        header::CONTENT_RANGE,
        HeaderValue::from_static("bytes 0-2399/5000"),
    )
}

fn build_app() -> App<()> {
    let mut app = App::new(());
    app.get("/hello").input::<()>().handle(hello).unwrap();
    app.get("/id").input::<()>().handle(request_id).unwrap();
    app.get("/raw-id").handle_raw(raw_request_id).unwrap();
    app.get("/large").input::<()>().handle(large_text).unwrap();
    app.get("/binary")
        .input::<()>()
        .handle(binary_octets)
        .unwrap();
    app.get("/small").input::<()>().handle(small_text).unwrap();
    app.get("/etag").handle_raw(etagged_text).unwrap();
    app.get("/partial").handle_raw(partial_text).unwrap();
    app.get("/content-range")
        .handle_raw(content_range_text)
        .unwrap();
    app
}

struct TestServer {
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    handle: JoinHandle<std::io::Result<()>>,
}

impl TestServer {
    async fn start(app: App<()>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown, receiver) = watch::channel(false);
        let handle = tokio::spawn(serve(listener, app, ServerConfig::default(), receiver));
        Self {
            addr,
            shutdown,
            handle,
        }
    }

    async fn stop(self) {
        let _ = self.shutdown.send(true);
        let result = tokio::time::timeout(Duration::from_secs(2), self.handle)
            .await
            .expect("server shutdown timed out")
            .expect("server task panicked");
        result.expect("server returned an io error");
    }
}

struct RawResponse {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl RawResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (field, value) = line.split_once(':')?;
            field.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

async fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> RawResponse {
    let mut request = format!("{method} {target} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n");
    for (name, value) in headers {
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    if !body.is_empty() {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");

    let mut wire = request.into_bytes();
    wire.extend_from_slice(body);

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(&wire).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut raw))
        .await
        .expect("response timed out")
        .unwrap();
    let boundary = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("response has no header terminator: {raw:?}"));
    let head = String::from_utf8_lossy(&raw[..boundary]).into_owned();
    let body = raw[boundary + 4..].to_vec();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("status code");
    RawResponse { status, head, body }
}

#[tokio::test]
async fn request_ids_are_generated_forwarded_and_exposed_to_typed_and_raw_handlers() {
    let server = TestServer::start(build_app().with_request_id(RequestIdConfig::new())).await;

    let response = send(server.addr, "GET", "/id", &[], b"").await;
    assert_eq!(response.status, 200);
    let generated = response
        .header("x-request-id")
        .expect("generated request id header")
        .to_owned();
    assert_eq!(generated.len(), 36);
    assert_eq!(response.body_text(), generated);

    let response = send(server.addr, "GET", "/raw-id", &[], b"").await;
    assert_eq!(response.status, 200);
    let raw_id = response
        .header("x-request-id")
        .expect("raw request id header")
        .to_owned();
    assert_eq!(raw_id.len(), 36);
    assert_eq!(response.body_text(), raw_id);

    let response = send(
        server.addr,
        "GET",
        "/id",
        &[("x-request-id", "ignored-by-default")],
        b"",
    )
    .await;
    assert_ne!(response.header("x-request-id"), Some("ignored-by-default"));

    let response = send(server.addr, "GET", "/missing", &[], b"").await;
    assert_eq!(response.status, 404);
    assert_eq!(response.header("x-request-id").map(str::len), Some(36));

    server.stop().await;

    let server = TestServer::start(
        build_app().with_request_id(
            RequestIdConfig::new()
                .header_name(HeaderName::from_static("x-trace-id"))
                .accept_incoming(true),
        ),
    )
    .await;

    let response = send(
        server.addr,
        "GET",
        "/id",
        &[("x-trace-id", "caller-supplied-id")],
        b"",
    )
    .await;
    assert_eq!(response.header("x-trace-id"), Some("caller-supplied-id"));
    assert_eq!(response.body_text(), "caller-supplied-id");

    let response = send(
        server.addr,
        "GET",
        "/id",
        &[("x-trace-id", "not valid")],
        b"",
    )
    .await;
    let replacement = response
        .header("x-trace-id")
        .expect("replacement request id header");
    assert_ne!(replacement, "not valid");
    assert_eq!(replacement.len(), 36);

    server.stop().await;
}

#[tokio::test]
async fn cors_preflights_and_actual_responses_apply_the_configured_policy() {
    let origins = ["https://app.example"];
    let cors = CorsConfig::new(origins)
        .allowed_methods([Method::GET, Method::POST])
        .allowed_headers([
            HeaderName::from_static("content-type"),
            HeaderName::from_static("x-token"),
        ])
        .exposed_headers([HeaderName::from_static("x-request-id")])
        .allow_credentials(true)
        .max_age(Duration::from_secs(600));
    let server = TestServer::start(build_app().with_cors(cors)).await;

    let response = send(
        server.addr,
        "OPTIONS",
        "/hello",
        &[
            ("Origin", "https://app.example"),
            ("Access-Control-Request-Method", "POST"),
            ("Access-Control-Request-Headers", "content-type, x-token"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.status, 204);
    assert_eq!(
        response.header("access-control-allow-origin"),
        Some("https://app.example")
    );
    assert_eq!(
        response.header("access-control-allow-methods"),
        Some("GET, POST")
    );
    assert_eq!(
        response.header("access-control-allow-headers"),
        Some("content-type, x-token")
    );
    assert_eq!(
        response.header("access-control-allow-credentials"),
        Some("true")
    );
    assert_eq!(response.header("access-control-max-age"), Some("600"));
    assert!(
        response
            .header("vary")
            .is_some_and(|vary| vary.contains("Access-Control-Request-Method"))
    );

    for (origin, method, request_headers) in [
        ("https://evil.example", "POST", "content-type"),
        ("https://app.example", "DELETE", "content-type"),
        ("https://app.example", "POST", "x-forbidden"),
    ] {
        let response = send(
            server.addr,
            "OPTIONS",
            "/hello",
            &[
                ("Origin", origin),
                ("Access-Control-Request-Method", method),
                ("Access-Control-Request-Headers", request_headers),
            ],
            b"",
        )
        .await;
        assert_eq!(response.status, 204);
        assert_eq!(response.header("access-control-allow-origin"), None);
    }

    let response = send(
        server.addr,
        "GET",
        "/hello",
        &[("Origin", "https://app.example")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.header("access-control-allow-origin"),
        Some("https://app.example")
    );
    assert_eq!(
        response.header("access-control-allow-credentials"),
        Some("true")
    );
    assert_eq!(
        response.header("access-control-expose-headers"),
        Some("x-request-id")
    );
    assert_eq!(response.header("vary"), Some("Origin"));

    let response = send(server.addr, "GET", "/hello", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("access-control-allow-origin"), None);

    server.stop().await;

    let server = TestServer::start(build_app().with_cors(CorsConfig::permissive())).await;
    let response = send(
        server.addr,
        "GET",
        "/hello",
        &[("Origin", "https://any.example")],
        b"",
    )
    .await;
    assert_eq!(response.header("access-control-allow-origin"), Some("*"));
    server.stop().await;
}

#[tokio::test]
async fn cors_credentials_require_exact_non_null_origins() {
    let server =
        TestServer::start(build_app().with_cors(CorsConfig::permissive().allow_credentials(true)))
            .await;
    for origin in ["https://any.example", "null"] {
        let preflight = send(
            server.addr,
            "OPTIONS",
            "/hello",
            &[("Origin", origin), ("Access-Control-Request-Method", "GET")],
            b"",
        )
        .await;
        assert_eq!(preflight.status, 204);
        assert_eq!(preflight.header("access-control-allow-origin"), None);
        assert_eq!(preflight.header("access-control-allow-credentials"), None);
        assert_eq!(preflight.header("access-control-allow-methods"), None);

        let actual = send(server.addr, "GET", "/hello", &[("Origin", origin)], b"").await;
        assert_eq!(actual.status, 200);
        assert_eq!(actual.header("access-control-allow-origin"), None);
        assert_eq!(actual.header("access-control-allow-credentials"), None);
    }
    server.stop().await;

    let server = TestServer::start(
        build_app().with_cors(CorsConfig::new(["https://app.example"]).allow_credentials(true)),
    )
    .await;
    let preflight = send(
        server.addr,
        "OPTIONS",
        "/hello",
        &[
            ("Origin", "https://app.example"),
            ("Access-Control-Request-Method", "GET"),
        ],
        b"",
    )
    .await;
    assert_eq!(preflight.status, 204);
    assert_eq!(
        preflight.header("access-control-allow-origin"),
        Some("https://app.example")
    );
    assert_eq!(
        preflight.header("access-control-allow-credentials"),
        Some("true")
    );

    let actual = send(
        server.addr,
        "GET",
        "/hello",
        &[("Origin", "https://app.example")],
        b"",
    )
    .await;
    assert_eq!(actual.status, 200);
    assert_eq!(
        actual.header("access-control-allow-origin"),
        Some("https://app.example")
    );
    assert_eq!(
        actual.header("access-control-allow-credentials"),
        Some("true")
    );
    assert_eq!(actual.header("vary"), Some("Origin"));

    for origin in ["null", "https://evil.example"] {
        let actual = send(server.addr, "GET", "/hello", &[("Origin", origin)], b"").await;
        assert_eq!(actual.status, 200);
        assert_eq!(actual.header("access-control-allow-origin"), None);
        assert_eq!(actual.header("access-control-allow-credentials"), None);
    }
    server.stop().await;

    let server =
        TestServer::start(build_app().with_cors(CorsConfig::new(["null"]).allow_credentials(true)))
            .await;
    let actual = send(server.addr, "GET", "/hello", &[("Origin", "null")], b"").await;
    assert_eq!(actual.status, 200);
    assert_eq!(actual.header("access-control-allow-origin"), None);
    assert_eq!(actual.header("access-control-allow-credentials"), None);
    server.stop().await;
}

#[tokio::test]
async fn cors_wildcard_without_credentials_still_handles_null_origin() {
    let server = TestServer::start(build_app().with_cors(CorsConfig::permissive())).await;

    let preflight = send(
        server.addr,
        "OPTIONS",
        "/hello",
        &[("Origin", "null"), ("Access-Control-Request-Method", "GET")],
        b"",
    )
    .await;
    assert_eq!(preflight.status, 204);
    assert_eq!(preflight.header("access-control-allow-origin"), Some("*"));
    assert_eq!(preflight.header("access-control-allow-credentials"), None);

    let actual = send(server.addr, "GET", "/hello", &[("Origin", "null")], b"").await;
    assert_eq!(actual.status, 200);
    assert_eq!(actual.header("access-control-allow-origin"), Some("*"));
    assert_eq!(actual.header("access-control-allow-credentials"), None);
    server.stop().await;
}

#[tokio::test]
async fn compression_negotiates_gzip_for_eligible_complete_responses() {
    let compression = CompressionConfig::new().min_size(64).level(6);
    let server = TestServer::start(build_app().with_compression(compression)).await;
    let expected = "compress me ".repeat(200);

    let response = send(
        server.addr,
        "GET",
        "/large",
        &[("Accept-Encoding", "gzip")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-encoding"), Some("gzip"));
    assert_eq!(response.header("vary"), Some("Accept-Encoding"));
    let mut decoder = GzDecoder::new(response.body.as_slice());
    let mut decoded = String::new();
    decoder.read_to_string(&mut decoded).unwrap();
    assert_eq!(decoded, expected);

    let response = send(server.addr, "GET", "/large", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-encoding"), None);
    assert_eq!(response.header("vary"), Some("Accept-Encoding"));
    assert_eq!(response.body_text(), expected);

    let response = send(
        server.addr,
        "GET",
        "/large",
        &[("Accept-Encoding", "br, gzip;q=0.5")],
        b"",
    )
    .await;
    assert_eq!(response.header("content-encoding"), Some("gzip"));

    let response = send(
        server.addr,
        "GET",
        "/large",
        &[("Accept-Encoding", "gzip;q=0")],
        b"",
    )
    .await;
    assert_eq!(response.header("content-encoding"), None);

    let response = send(
        server.addr,
        "GET",
        "/binary",
        &[("Accept-Encoding", "gzip")],
        b"",
    )
    .await;
    assert_eq!(response.header("content-encoding"), None);
    assert_eq!(response.header("vary"), None);

    let response = send(
        server.addr,
        "GET",
        "/small",
        &[("Accept-Encoding", "gzip")],
        b"",
    )
    .await;
    assert_eq!(response.header("content-encoding"), None);
    assert_eq!(response.header("vary"), None);

    server.stop().await;
}

#[tokio::test]
async fn compression_weakens_strong_etags_and_skips_partial_responses() {
    let compression = CompressionConfig::new().min_size(0).level(6);
    let server = TestServer::start(build_app().with_compression(compression)).await;
    let expected = "compress me ".repeat(200);

    let response = send(
        server.addr,
        "GET",
        "/etag",
        &[("Accept-Encoding", "gzip")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-encoding"), Some("gzip"));
    assert_eq!(response.header("etag"), Some("W/\"strong-tag\""));
    let mut decoder = GzDecoder::new(response.body.as_slice());
    let mut decoded = String::new();
    decoder.read_to_string(&mut decoded).unwrap();
    assert_eq!(decoded, expected);

    let response = send(server.addr, "GET", "/etag", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-encoding"), None);
    assert_eq!(response.header("etag"), Some("\"strong-tag\""));
    assert_eq!(response.body_text(), expected);

    for path in ["/partial", "/content-range"] {
        let response = send(
            server.addr,
            "GET",
            path,
            &[("Accept-Encoding", "gzip")],
            b"",
        )
        .await;
        assert_eq!(response.header("content-encoding"), None, "{path}");
        assert_eq!(response.header("etag"), Some("\"strong-tag\""), "{path}");
        assert_eq!(
            response.header("content-range"),
            Some("bytes 0-2399/5000"),
            "{path}"
        );
        assert_eq!(response.body_text(), expected, "{path}");
    }

    server.stop().await;
}

struct EventCounter(Arc<AtomicUsize>);

impl tracing::Subscriber for EventCounter {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, _event: &tracing::Event<'_>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

#[tokio::test]
async fn tracing_emits_one_opt_in_event_per_request() {
    let events = Arc::new(AtomicUsize::new(0));
    let _guard = tracing::subscriber::set_default(EventCounter(Arc::clone(&events)));

    let server = TestServer::start(
        build_app()
            .with_request_id(RequestIdConfig::new())
            .with_tracing(TracingConfig::new()),
    )
    .await;
    let response = send(server.addr, "GET", "/hello", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(events.load(Ordering::SeqCst), 1);
    server.stop().await;

    let server = TestServer::start(build_app()).await;
    let response = send(server.addr, "GET", "/hello", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(events.load(Ordering::SeqCst), 1);
    server.stop().await;
}
