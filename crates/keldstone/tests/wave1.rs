use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::{HeaderName, HeaderValue, StatusCode};
use keldstone::{
    App, Bytes, CorsConfig, Ctx, ErrorContext, Html, Input, Json, JsonSchema, Middleware, NextHttp,
    NoContent, ProblemDetails, RawCtx, Redirect, RequestContext, RequestIdConfig, Response,
    ResponseFuture, ServerConfig, ServerHandle, Text,
};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

struct TestServer {
    addr: SocketAddr,
    handle: Option<ServerHandle>,
    task: JoinHandle<std::io::Result<()>>,
}

impl TestServer {
    async fn start(app: App<()>) -> Self {
        let (server, handle) = app
            .bind("127.0.0.1:0", ServerConfig::default())
            .await
            .unwrap();
        let addr = handle.local_addr();
        let task = tokio::spawn(server.serve());
        Self {
            addr,
            handle: Some(handle),
            task,
        }
    }

    async fn stop(mut self) {
        self.handle.take().unwrap().shutdown();
        let result = tokio::time::timeout(Duration::from_secs(2), self.task)
            .await
            .expect("server shutdown timed out")
            .expect("server task panicked");
        result.expect("server returned an io error");
    }
}

struct RawResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RawResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn problem(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("problem JSON")
    }
}

async fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> RawResponse {
    let mut wire = format!("{method} {target} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n");
    for (name, value) in headers {
        wire.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        wire.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    wire.push_str("\r\n");

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(wire.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body).await.unwrap();
    }
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut raw))
        .await
        .expect("response timed out")
        .unwrap();

    let boundary = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header terminator");
    let head = String::from_utf8_lossy(&raw[..boundary]);
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("status code");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    RawResponse {
        status,
        headers,
        body: raw[boundary + 4..].to_vec(),
    }
}

struct Marker {
    header: &'static str,
    value: &'static str,
}

impl Marker {
    fn new(header: &'static str, value: &'static str) -> Self {
        Self { header, value }
    }
}

impl<S> Middleware<S> for Marker
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let mut response = next.run(ctx).await;
            response.headers_mut().append(
                HeaderName::from_static(self.header),
                HeaderValue::from_static(self.value),
            );
            response
        })
    }
}

struct Stop(StatusCode);

impl<S> Middleware<S> for Stop
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        _ctx: RequestContext<'a, S>,
        _next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        let status = self.0;
        Box::pin(async move { Response::empty(status) })
    }
}

struct Hang;

impl<S> Middleware<S> for Hang
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            next.run(ctx).await
        })
    }
}

struct PanicMiddleware;

impl<S> Middleware<S> for PanicMiddleware
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        _ctx: RequestContext<'a, S>,
        _next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            panic!("middleware panic");
            #[allow(unreachable_code)]
            Response::empty(StatusCode::OK)
        })
    }
}

struct RouteReporter;

impl<S> Middleware<S> for RouteReporter
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        let template = ctx.route().map(|route| route.template().to_owned());
        let name = ctx
            .route()
            .and_then(|route| route.name().map(str::to_owned));
        Box::pin(async move {
            let mut response = next.run(ctx).await;
            if let Some(template) = template {
                response.headers_mut().append(
                    HeaderName::from_static("x-route-template"),
                    HeaderValue::from_str(&template).unwrap(),
                );
            }
            if let Some(name) = name {
                response.headers_mut().append(
                    HeaderName::from_static("x-route-name"),
                    HeaderValue::from_str(&name).unwrap(),
                );
            }
            response
        })
    }
}

#[derive(Input)]
struct IdInput {
    #[input(path)]
    id: u32,
}

async fn show_id(ctx: Ctx<IdInput, ()>) -> Text<String> {
    Text(ctx.id.to_string())
}

async fn ok(_ctx: Ctx<(), ()>) -> NoContent {
    NoContent
}

async fn raw_ok(_ctx: RawCtx<()>) -> Text<&'static str> {
    Text("raw")
}

#[test]
fn group_prefixes_and_relative_route_paths_are_rejected() {
    let mut app = App::new(());
    assert!(app.group("api", |_| Ok(())).is_err());
    assert!(app.group("/api/", |_| Ok(())).is_err());
    assert!(app.group("/{*path}", |_| Ok(())).is_err());
    assert!(
        app.group("/api", |api| {
            api.get("relative").input::<()>().handle(ok)?;
            Ok(())
        })
        .is_err()
    );
}

#[test]
fn empty_child_paths_register_at_the_group_root() {
    let mut app = App::new(());
    app.group("/incidents", |group| {
        group.post("").input::<()>().handle(ok)?;
        Ok(())
    })
    .unwrap();
    app.group("/", |group| {
        group.get("").input::<()>().handle(ok)?;
        Ok(())
    })
    .unwrap();
    app.group("/api", |api| {
        api.group("/incidents", |group| {
            group.post("").input::<()>().handle(ok)?;
            Ok(())
        })?;
        Ok(())
    })
    .unwrap();

    let routes = app
        .route_metadata()
        .iter()
        .filter(|route| route.method() == http::Method::GET || route.method() == http::Method::POST)
        .map(|route| {
            (
                route.method().as_str().to_owned(),
                route.template().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    assert!(routes.contains(&("POST".to_owned(), "/incidents".to_owned())));
    assert!(routes.contains(&("GET".to_owned(), "/".to_owned())));
    assert!(routes.contains(&("POST".to_owned(), "/api/incidents".to_owned())));
    for (_, path) in routes {
        assert!(!path.ends_with("//"), "double slash in {path}");
        assert!(!path.is_empty(), "empty route path");
    }
}

#[tokio::test]
async fn groups_compose_prefixes_middleware_and_metadata() {
    let mut app = App::new(()).layer(Marker::new("x-app", "app"));
    app.group("/api", |api| {
        api.layer(Marker::new("x-group", "group"));
        api.layer(RouteReporter);
        api.get("/items/{id}").input::<IdInput>().handle(show_id)?;
        api.get("/named").name("named").input::<()>().handle(ok)?;
        api.group("/v1", |v1| {
            v1.layer(Marker::new("x-nested", "nested"));
            v1.get("/ping").input::<()>().handle(ok)?;
            Ok(())
        })?;
        Ok(())
    })
    .unwrap();
    app.group("/blocked", |api| {
        api.layer(Stop(StatusCode::UNAUTHORIZED));
        api.get("/items/{id}").input::<IdInput>().handle(show_id)?;
        Ok(())
    })
    .unwrap();
    app.group("/late", |api| {
        api.get("/before").input::<()>().handle(ok)?;
        api.layer(Marker::new("x-late", "late"));
        api.get("/after").input::<()>().handle(ok)?;
        Ok(())
    })
    .unwrap();
    app.group("/raw", |api| {
        api.layer(Marker::new("x-raw", "raw"));
        api.get("/item").name("raw_item").handle_raw(raw_ok)?;
        Ok(())
    })
    .unwrap();

    let metadata = app.route_metadata();
    assert!(metadata.iter().any(|route| {
        route.method() == http::Method::GET
            && route.template() == "/api/named"
            && route.name() == Some("named")
    }));
    assert!(
        metadata
            .iter()
            .any(|route| { route.template() == "/api/v1/ping" && route.name().is_none() })
    );
    assert!(metadata.iter().any(|route| {
        route.method() == http::Method::GET
            && route.template() == "/raw/item"
            && route.name() == Some("raw_item")
    }));

    let server = TestServer::start(app).await;

    let response = send(server.addr, "GET", "/api/items/7", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"7");
    assert_eq!(response.header("x-app"), Some("app"));
    assert_eq!(response.header("x-group"), Some("group"));
    assert_eq!(response.header("x-nested"), None);
    assert_eq!(response.header("x-route-template"), Some("/api/items/{id}"));

    let response = send(server.addr, "GET", "/api/named", &[], b"").await;
    assert_eq!(response.status, 204);
    assert_eq!(response.header("x-route-name"), Some("named"));

    let response = send(server.addr, "GET", "/api/v1/ping", &[], b"").await;
    assert_eq!(response.status, 204);
    assert_eq!(response.header("x-group"), Some("group"));
    assert_eq!(response.header("x-nested"), Some("nested"));

    let response = send(server.addr, "HEAD", "/api/items/7", &[], b"").await;
    assert_eq!(response.status, 200);
    assert!(response.body.is_empty());
    assert_eq!(response.header("x-group"), Some("group"));

    let response = send(server.addr, "OPTIONS", "/api/items/7", &[], b"").await;
    assert_eq!(response.status, 204);
    assert_eq!(response.header("x-app"), Some("app"));
    assert_eq!(response.header("x-group"), None);

    let response = send(server.addr, "PATCH", "/api/items/7", &[], b"").await;
    assert_eq!(response.status, 405);
    assert_eq!(response.header("x-app"), Some("app"));
    assert_eq!(response.header("x-group"), None);

    let response = send(server.addr, "GET", "/missing", &[], b"").await;
    assert_eq!(response.status, 404);
    assert_eq!(response.header("x-app"), Some("app"));
    assert_eq!(response.header("x-group"), None);

    let response = send(server.addr, "GET", "/blocked/items/not-a-number", &[], b"").await;
    assert_eq!(response.status, 401);

    let response = send(server.addr, "GET", "/late/before", &[], b"").await;
    assert_eq!(response.status, 204);
    assert_eq!(response.header("x-late"), None);
    let response = send(server.addr, "GET", "/late/after", &[], b"").await;
    assert_eq!(response.status, 204);
    assert_eq!(response.header("x-late"), Some("late"));

    let response = send(server.addr, "GET", "/raw/item", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"raw");
    assert_eq!(response.header("x-raw"), Some("raw"));

    server.stop().await;
}

#[tokio::test]
async fn app_middleware_wraps_cors_preflight() {
    let app = App::new(())
        .layer(Marker::new("x-app", "app"))
        .with_cors(CorsConfig::new(["https://example.com"]));
    let mut app = app;
    app.get("/items").input::<()>().handle(ok).unwrap();

    let server = TestServer::start(app).await;
    let response = send(
        server.addr,
        "OPTIONS",
        "/items",
        &[
            ("Origin", "https://example.com"),
            ("Access-Control-Request-Method", "GET"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.status, 204);
    assert_eq!(response.header("x-app"), Some("app"));
    assert_eq!(
        response.header("access-control-allow-origin"),
        Some("https://example.com")
    );
    server.stop().await;
}

#[tokio::test]
async fn middleware_failures_are_contained_by_the_handler_boundary() {
    let mut timed_app = App::new(())
        .with_handler_timeout(Duration::from_millis(10))
        .layer(Hang);
    timed_app.get("/").input::<()>().handle(ok).unwrap();
    let timed_server = TestServer::start(timed_app).await;
    assert_eq!(
        send(timed_server.addr, "GET", "/", &[], b"").await.status,
        504
    );
    timed_server.stop().await;

    let mut panicking_app = App::new(()).layer(PanicMiddleware);
    panicking_app.get("/").input::<()>().handle(ok).unwrap();
    let panicking_server = TestServer::start(panicking_app).await;
    assert_eq!(
        send(panicking_server.addr, "GET", "/", &[], b"")
            .await
            .status,
        500
    );
    panicking_server.stop().await;
}

#[derive(Input, Serialize, JsonSchema)]
struct Tracked {
    #[input(path, rename = "id")]
    item_id: u32,
    #[input(query, rename = "q")]
    search: Option<String>,
    #[input(query, in = ["small", "large"])]
    size: Option<String>,
    #[input(header = "x-request-id")]
    request_id: Option<String>,
    #[input(header = "x-required")]
    required: String,
    #[input(cookie = "session")]
    session: String,
}

async fn tracked(ctx: Ctx<Tracked, ()>) -> Json<Tracked> {
    Json(ctx.input)
}

#[tokio::test]
async fn typed_header_cookie_and_wire_name_inputs_decode() {
    let mut app = App::new(());
    app.get("/items/{id}")
        .input::<Tracked>()
        .handle(tracked)
        .unwrap();
    let server = TestServer::start(app).await;

    let response = send(
        server.addr,
        "GET",
        "/items/42?q=hello&size=large",
        &[
            ("X-Request-Id", "req-1"),
            ("X-Required", "yes"),
            ("Cookie", "other=1; session=abc; theme=dark"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.status, 200, "{:?}", response.problem());
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["item_id"], 42);
    assert_eq!(body["search"], "hello");
    assert_eq!(body["size"], "large");
    assert_eq!(body["request_id"], "req-1");
    assert_eq!(body["required"], "yes");
    assert_eq!(body["session"], "abc");

    let response = send(
        server.addr,
        "GET",
        "/items/42?q=hello&size=medium",
        &[("X-Required", "yes"), ("Cookie", "session=abc")],
        b"",
    )
    .await;
    assert_eq!(response.status, 400);
    let problem = response.problem();
    assert_eq!(problem["errors"][0]["pointer"], "#/query/size");
    assert_eq!(problem["errors"][0]["code"], "enum");

    let response = send(
        server.addr,
        "GET",
        "/items/42",
        &[("Cookie", "session=abc")],
        b"",
    )
    .await;
    assert_eq!(response.status, 400);
    let problem = response.problem();
    assert_eq!(problem["errors"][0]["pointer"], "#/headers/x-required");
    assert_eq!(problem["errors"][0]["code"], "missing");

    let response = send(
        server.addr,
        "GET",
        "/items/42",
        &[("X-Required", "yes")],
        b"",
    )
    .await;
    assert_eq!(response.status, 400);
    let problem = response.problem();
    assert_eq!(problem["errors"][0]["pointer"], "#/cookies/session");
    assert_eq!(problem["errors"][0]["code"], "missing");

    let response = send(
        server.addr,
        "GET",
        "/items/42",
        &[
            ("X-Required", "yes"),
            ("X-Required", "again"),
            ("Cookie", "session=abc"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.status, 400);
    let problem = response.problem();
    assert_eq!(problem["errors"][0]["pointer"], "#/headers/x-required");
    assert_eq!(problem["errors"][0]["code"], "duplicate");

    assert_eq!(<Tracked as Input>::PATH_FIELDS, &["id"]);
    assert_eq!(<Tracked as Input>::QUERY_FIELDS, &["q", "size"]);
    assert_eq!(
        <Tracked as Input>::HEADER_FIELDS,
        &["x-request-id", "x-required"]
    );
    assert_eq!(<Tracked as Input>::COOKIE_FIELDS, &["session"]);
    let headers = <Tracked as Input>::header_contract();
    assert_eq!(headers[0].name, "x-request-id");
    assert_eq!(headers[1].name, "x-required");
    let cookies = <Tracked as Input>::cookie_contract();
    assert_eq!(cookies[0].name, "session");

    server.stop().await;
}

async fn text_handler(_ctx: Ctx<(), ()>) -> Text<&'static str> {
    Text("hello")
}

async fn html_handler(_ctx: Ctx<(), ()>) -> Html<&'static str> {
    Html("<p>hello</p>")
}

async fn bytes_handler(_ctx: Ctx<(), ()>) -> Bytes<Vec<u8>> {
    Bytes(vec![0, 1, 2])
}

async fn redirect_handler(_ctx: Ctx<(), ()>) -> Redirect {
    Redirect::to("/target")
}

async fn bad_redirect_handler(_ctx: Ctx<(), ()>) -> Redirect {
    Redirect::to("bad\nvalue")
}

async fn error_handler(_ctx: Ctx<(), ()>) -> ProblemDetails {
    ProblemDetails::new(StatusCode::INTERNAL_SERVER_ERROR, "Boom")
}

#[tokio::test]
async fn response_wrappers_set_status_headers_and_bodies() {
    let mut app = App::new(());
    app.get("/text").input::<()>().handle(text_handler).unwrap();
    app.get("/html").input::<()>().handle(html_handler).unwrap();
    app.get("/bytes")
        .input::<()>()
        .handle(bytes_handler)
        .unwrap();
    app.get("/redirect")
        .input::<()>()
        .handle(redirect_handler)
        .unwrap();
    app.get("/bad-redirect")
        .input::<()>()
        .handle(bad_redirect_handler)
        .unwrap();
    let server = TestServer::start(app).await;

    let response = send(server.addr, "GET", "/text", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(response.body, b"hello");

    let response = send(server.addr, "GET", "/html", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(response.body, b"<p>hello</p>");

    let response = send(server.addr, "GET", "/bytes", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(response.body, [0, 1, 2]);

    let response = send(server.addr, "GET", "/redirect", &[], b"").await;
    assert_eq!(response.status, 303);
    assert_eq!(response.header("location"), Some("/target"));
    assert!(response.body.is_empty());

    let response = send(server.addr, "GET", "/bad-redirect", &[], b"").await;
    assert_eq!(response.status, 500);

    server.stop().await;
}

#[derive(Input)]
struct HookInput {
    #[input(query)]
    id: u32,
}

async fn hook_validation(ctx: Ctx<HookInput, ()>) -> NoContent {
    let _ = ctx.id;
    NoContent
}

#[tokio::test]
async fn error_hook_reports_4xx_and_5xx_after_response_shaping() {
    let events = Arc::new(Mutex::new(Vec::<ErrorContext>::new()));
    let recorded = Arc::clone(&events);
    let mut app = App::new(())
        .with_request_id(RequestIdConfig::new())
        .with_error_hook(move |context| {
            recorded.lock().unwrap().push(context.clone());
        });
    app.get("/error")
        .input::<()>()
        .handle(error_handler)
        .unwrap();
    app.get("/validation")
        .input::<HookInput>()
        .handle(hook_validation)
        .unwrap();
    app.get("/ok").input::<()>().handle(ok).unwrap();
    let server = TestServer::start(app).await;

    assert_eq!(send(server.addr, "GET", "/ok", &[], b"").await.status, 204);
    assert_eq!(
        send(server.addr, "GET", "/missing", &[], b"").await.status,
        404
    );
    assert_eq!(
        send(server.addr, "GET", "/validation", &[], b"")
            .await
            .status,
        400
    );
    assert_eq!(
        send(server.addr, "GET", "/error", &[], b"").await.status,
        500
    );

    {
        let events = events.lock().unwrap();
        let statuses: Vec<u16> = events.iter().map(|event| event.status.as_u16()).collect();
        assert_eq!(statuses, [404, 400, 500]);
        assert!(events.iter().all(|event| event.request_id.is_some()));
        assert_eq!(events[0].method, http::Method::GET);
        assert_eq!(events[0].path, "/missing");
    }
    server.stop().await;
}

#[tokio::test]
async fn error_hook_panics_do_not_change_responses() {
    let mut app = App::new(()).with_error_hook(|_| panic!("hook panic"));
    app.get("/error")
        .input::<()>()
        .handle(error_handler)
        .unwrap();
    let server = TestServer::start(app).await;
    assert_eq!(
        send(server.addr, "GET", "/error", &[], b"").await.status,
        500
    );
    assert_eq!(
        send(server.addr, "GET", "/missing", &[], b"").await.status,
        404
    );
    server.stop().await;
}

#[cfg(feature = "validation")]
mod validation_tests {
    use super::*;
    use keldstone::validation::garde;

    #[derive(Input)]
    struct ScalarValidation {
        #[input(query, pattern = "^[a-z]{2}[0-9]+$")]
        code: String,
        #[input(query, format = "email")]
        email: String,
        #[input(query, format = "uuid")]
        uuid: Option<String>,
    }

    async fn scalar_validation(ctx: Ctx<ScalarValidation, ()>) -> NoContent {
        let _ = (&ctx.code, &ctx.email, ctx.uuid.as_deref());
        NoContent
    }

    #[derive(serde::Deserialize, JsonSchema, garde::Validate)]
    struct BodyPayload {
        #[garde(email)]
        email: String,
        #[garde(length(min = 3, chars))]
        name: String,
    }

    #[derive(Input)]
    struct BodyValidation {
        #[input(body, validate)]
        payload: BodyPayload,
    }

    async fn body_validation(ctx: Ctx<BodyValidation, ()>) -> NoContent {
        let _ = (&ctx.payload.email, &ctx.payload.name);
        NoContent
    }

    #[tokio::test]
    async fn pattern_and_format_constraints_report_stable_codes() {
        let mut app = App::new(());
        app.get("/scalar")
            .input::<ScalarValidation>()
            .handle(scalar_validation)
            .unwrap();
        let server = TestServer::start(app).await;

        let response = send(
            server.addr,
            "GET",
            "/scalar?code=ab12&email=a@example.com&uuid=550e8400-e29b-41d4-a716-446655440000",
            &[],
            b"",
        )
        .await;
        assert_eq!(response.status, 204, "{:?}", response.problem());

        let response = send(
            server.addr,
            "GET",
            "/scalar?code=bad&email=a@example.com",
            &[],
            b"",
        )
        .await;
        assert_eq!(response.status, 400);
        assert_eq!(response.problem()["errors"][0]["pointer"], "#/query/code");
        assert_eq!(response.problem()["errors"][0]["code"], "pattern");

        let response = send(
            server.addr,
            "GET",
            "/scalar?code=ab12&email=not-an-email",
            &[],
            b"",
        )
        .await;
        assert_eq!(response.status, 400);
        assert_eq!(response.problem()["errors"][0]["pointer"], "#/query/email");
        assert_eq!(response.problem()["errors"][0]["code"], "format");

        let response = send(
            server.addr,
            "GET",
            "/scalar?code=ab12&email=a@example.com&uuid=not-a-uuid",
            &[],
            b"",
        )
        .await;
        assert_eq!(response.status, 400);
        assert_eq!(response.problem()["errors"][0]["pointer"], "#/query/uuid");
        assert_eq!(response.problem()["errors"][0]["code"], "format");

        server.stop().await;
    }

    #[tokio::test]
    async fn body_validation_maps_garde_paths_below_body() {
        let mut app = App::new(());
        app.post("/body")
            .input::<BodyValidation>()
            .handle(body_validation)
            .unwrap();
        let server = TestServer::start(app).await;

        let response = send(
            server.addr,
            "POST",
            "/body",
            &[("Content-Type", "application/json")],
            br#"{"email":"a@example.com","name":"alice"}"#,
        )
        .await;
        assert_eq!(response.status, 204, "{:?}", response.problem());

        let response = send(
            server.addr,
            "POST",
            "/body",
            &[("Content-Type", "application/json")],
            br#"{"email":"not-an-email","name":"ab"}"#,
        )
        .await;
        assert_eq!(response.status, 400);
        let problem = response.problem();
        let errors = problem["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 2);
        assert!(
            errors
                .iter()
                .any(|issue| { issue["pointer"] == "#/body/email" && issue["code"] == "invalid" })
        );
        assert!(
            errors
                .iter()
                .any(|issue| { issue["pointer"] == "#/body/name" && issue["code"] == "invalid" })
        );

        server.stop().await;
    }
}
