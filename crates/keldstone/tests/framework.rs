use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use http::{HeaderValue, StatusCode, header};
use keldstone::{
    App, Created, Ctx, Input, Json, JsonSchema, Layer, Next, NoContent, PathParams, ProblemDetails,
    QueryParams, RawCtx, RawInput, Response, ResponseFuture, RouteError, ServerConfig, serve,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

struct AppState {
    greeting: String,
    next_id: AtomicU64,
}

#[derive(Input)]
struct GetUser {
    #[input(path)]
    id: u64,
    #[input(query)]
    verbose: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct NewUser {
    name: String,
}

#[derive(Deserialize, JsonSchema)]
struct NewUserDraft {
    user: NewUser,
}

#[derive(Input)]
struct CreateUser {
    #[input(body)]
    draft: NewUserDraft,
}

#[derive(Input)]
struct DeleteUser {
    #[input(path)]
    id: u64,
}

#[derive(Input, Serialize, JsonSchema)]
struct EchoQuery {
    #[input(query)]
    page: Option<u32>,
    #[input(query)]
    tags: Vec<String>,
    #[input(query)]
    flag: bool,
}

#[derive(Input, Serialize, JsonSchema)]
struct FileInput {
    #[input(path)]
    path: String,
}

#[derive(Debug, Input)]
struct TwoRequired {
    #[input(query)]
    first: u32,
    #[input(query)]
    second: u32,
}

#[derive(Serialize, JsonSchema)]
struct UserView {
    id: u64,
    name: String,
    verbose: bool,
}

#[derive(Serialize, JsonSchema)]
struct GuardedView {
    user: String,
    layer: String,
    greeting: String,
}

async fn get_user(ctx: Ctx<GetUser, AppState>) -> Json<UserView> {
    Json(UserView {
        id: ctx.id,
        name: ctx.state().greeting.clone(),
        verbose: ctx.verbose.unwrap_or(false),
    })
}

async fn create_user(ctx: Ctx<CreateUser, AppState>) -> Created<UserView> {
    let id = ctx.state().next_id.fetch_add(1, Ordering::Relaxed);
    Created(UserView {
        id,
        name: ctx.draft.user.name.clone(),
        verbose: false,
    })
}

async fn delete_user(ctx: Ctx<DeleteUser, AppState>) -> NoContent {
    let _ = ctx.id;
    NoContent
}

async fn echo_query(ctx: Ctx<EchoQuery, AppState>) -> Json<EchoQuery> {
    Json(ctx.input)
}

async fn get_file(ctx: Ctx<FileInput, AppState>) -> Json<FileInput> {
    Json(ctx.input)
}

async fn fail(_ctx: Ctx<(), AppState>) -> Result<Json<UserView>, ProblemDetails> {
    Err(ProblemDetails::new(StatusCode::CONFLICT, "Conflict").with_detail("already exists"))
}

async fn raw(_ctx: Ctx<(), AppState>) -> Response {
    Response::full(StatusCode::OK, b"raw-body".to_vec())
        .with_header(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))
}

struct AuthUser(String);

struct LayerMarker(String);

struct MarkerLayer;

impl<C, S> Layer<C, S> for MarkerLayer
where
    C: Send + 'static,
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, mut ctx: Ctx<C, S>, next: Next<'a, C, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            ctx.extensions_mut()
                .insert(LayerMarker("from-layer".to_owned()));
            let mut response = next.run(ctx).await;
            response.headers_mut().append(
                header::HeaderName::from_static("x-layer"),
                HeaderValue::from_static("applied"),
            );
            response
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
    ctx.extensions_mut().insert(AuthUser("admin".to_owned()));
    Ok(ctx)
}

async fn guarded(ctx: Ctx<(), AppState>) -> Json<GuardedView> {
    let user = ctx
        .extensions()
        .get::<AuthUser>()
        .map(|value| value.0.clone())
        .unwrap_or_default();
    let layer = ctx
        .extensions()
        .get::<LayerMarker>()
        .map(|value| value.0.clone())
        .unwrap_or_default();
    Json(GuardedView {
        user,
        layer,
        greeting: ctx.state().greeting.clone(),
    })
}

async fn raw_absent(ctx: Ctx<(), AppState>) -> Json<bool> {
    Json(ctx.raw_request().is_none())
}

async fn raw_route(ctx: RawCtx<AppState>) -> Response {
    let id = ctx.request.path_param("id").unwrap_or("-");
    let query = ctx.request.query.as_deref().unwrap_or("-");
    let header = ctx
        .request
        .headers
        .get("x-test")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("-");
    let body = format!(
        "id={id};query={query};header={header};greeting={}",
        ctx.state().greeting
    );
    Response::full(StatusCode::OK, body.into_bytes())
        .with_header(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))
}

async fn slow(_ctx: Ctx<(), AppState>) -> NoContent {
    tokio::time::sleep(Duration::from_millis(200)).await;
    NoContent
}

async fn panics(_ctx: Ctx<(), AppState>) -> NoContent {
    panic!("test handler panic");
}

fn build_app() -> App<AppState> {
    let mut app = App::new(AppState {
        greeting: "Ada".to_owned(),
        next_id: AtomicU64::new(10),
    });
    app.get("/users/{id}")
        .input::<GetUser>()
        .handle(get_user)
        .unwrap();
    app.post("/users")
        .input::<CreateUser>()
        .handle(create_user)
        .unwrap();
    app.delete("/users/{id}")
        .input::<DeleteUser>()
        .handle(delete_user)
        .unwrap();
    app.get("/query")
        .input::<EchoQuery>()
        .handle(echo_query)
        .unwrap();
    app.get("/files/{*path}")
        .input::<FileInput>()
        .handle(get_file)
        .unwrap();
    app.get("/fail").input::<()>().handle(fail).unwrap();
    app.get("/raw").input::<()>().handle(raw).unwrap();
    app.get("/raw-absent")
        .input::<()>()
        .handle(raw_absent)
        .unwrap();
    app.get("/raw-route/{id}").handle_raw(raw_route).unwrap();
    app.get("/guarded")
        .input::<()>()
        .with_raw_request()
        .layer(MarkerLayer)
        .guard(require_auth)
        .handle(guarded)
        .unwrap();
    app.get("/slow").input::<()>().handle(slow).unwrap();
    app.get("/panic").input::<()>().handle(panics).unwrap();
    app
}

struct TestServer {
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    handle: JoinHandle<std::io::Result<()>>,
}

impl TestServer {
    async fn start(app: App<AppState>) -> Self {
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
    body: String,
}

impl RawResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (field, value) = line.split_once(':')?;
            field.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).expect("valid JSON body")
    }
}

async fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &str,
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
    request.push_str(body);

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut raw))
        .await
        .expect("response timed out")
        .unwrap();
    let raw = String::from_utf8(raw).expect("ASCII response");
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("response has no header terminator: {raw:?}"));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("status code");
    RawResponse {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_routes_parse_inputs_and_build_responses() {
    let server = TestServer::start(build_app()).await;

    let response = send(server.addr, "GET", "/users/42?verbose=true", &[], "").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("application/json"));
    assert_eq!(
        response.json(),
        serde_json::json!({"id": 42, "name": "Ada", "verbose": true})
    );

    let response = send(server.addr, "GET", "/users/42?verbose=maybe", &[], "").await;
    assert_eq!(response.status, 400);
    assert_eq!(
        response.header("content-type"),
        Some("application/problem+json")
    );
    let problem = response.json();
    assert_eq!(problem["errors"][0]["pointer"], "#/query/verbose");
    assert_eq!(problem["errors"][0]["code"], "invalid");

    let response = send(server.addr, "GET", "/users/not-a-number", &[], "").await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["errors"][0]["pointer"], "#/path/id");

    let response = send(
        server.addr,
        "POST",
        "/users",
        &[("Content-Type", "application/json")],
        r#"{"user":{"name":"Grace"}}"#,
    )
    .await;
    assert_eq!(response.status, 201);
    assert_eq!(
        response.json(),
        serde_json::json!({"id": 10, "name": "Grace", "verbose": false})
    );

    let response = send(
        server.addr,
        "POST",
        "/users",
        &[],
        r#"{"user":{"name":"x"}}"#,
    )
    .await;
    assert_eq!(response.status, 415);
    assert_eq!(response.json()["title"], "Unsupported Media Type");

    let response = send(
        server.addr,
        "POST",
        "/users",
        &[("Content-Type", "application/json")],
        r#"{"user":{}}"#,
    )
    .await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["errors"][0]["pointer"], "#/body/user");
    assert_eq!(response.json()["errors"][0]["code"], "invalid_value");

    let response = send(
        server.addr,
        "POST",
        "/users",
        &[("Content-Type", "application/json")],
        r#"{"user":{"name":5}}"#,
    )
    .await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["errors"][0]["pointer"], "#/body/user/name");

    let response = send(
        server.addr,
        "POST",
        "/users",
        &[("Content-Type", "application/json")],
        "{",
    )
    .await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["errors"][0]["pointer"], "#/body");
    assert_eq!(response.json()["errors"][0]["code"], "invalid_json");

    let response = send(server.addr, "DELETE", "/users/7", &[], "").await;
    assert_eq!(response.status, 204);
    assert!(response.body.is_empty());

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn query_arrays_catch_all_and_handler_errors_work() {
    let server = TestServer::start(build_app()).await;

    let response = send(
        server.addr,
        "GET",
        "/query?flag=true&tags=a&tags=b&page=2",
        &[],
        "",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.json(),
        serde_json::json!({"page": 2, "tags": ["a", "b"], "flag": true})
    );

    let response = send(server.addr, "GET", "/query?tags=a", &[], "").await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["errors"][0]["pointer"], "#/query/flag");
    assert_eq!(response.json()["errors"][0]["code"], "missing");

    let response = send(server.addr, "GET", "/query?flag=true&page=bad", &[], "").await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["errors"][0]["pointer"], "#/query/page");

    let response = send(server.addr, "GET", "/query?flag=true&page=%G1", &[], "").await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["errors"][0]["pointer"], "#/query");
    assert_eq!(response.json()["errors"][0]["code"], "invalid_encoding");

    let response = send(server.addr, "GET", "/files/docs/a%20b.txt", &[], "").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.json(), serde_json::json!({"path": "docs/a b.txt"}));

    let response = send(server.addr, "GET", "/files/%ZZ", &[], "").await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["errors"][0]["pointer"], "#/path/path");
    assert_eq!(response.json()["errors"][0]["code"], "invalid_encoding");

    let response = send(server.addr, "GET", "/fail", &[], "").await;
    assert_eq!(response.status, 409);
    let problem = response.json();
    assert_eq!(problem["type"], "about:blank");
    assert_eq!(problem["title"], "Conflict");
    assert_eq!(problem["status"], 409);
    assert_eq!(problem["detail"], "already exists");
    assert!(problem.get("errors").is_none());

    let response = send(server.addr, "GET", "/raw", &[], "").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("text/plain"));
    assert_eq!(response.body, "raw-body");

    let response = send(server.addr, "GET", "/missing", &[], "").await;
    assert_eq!(response.status, 404);
    assert_eq!(response.json()["title"], "Not Found");

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn head_options_and_method_not_allowed_are_generated() {
    let server = TestServer::start(build_app()).await;

    let get = send(server.addr, "GET", "/users/1", &[], "").await;
    assert_eq!(get.status, 200);
    let content_length = get
        .header("content-length")
        .expect("GET content length")
        .to_owned();

    let response = send(server.addr, "HEAD", "/users/1", &[], "").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("application/json"));
    assert_eq!(
        response.header("content-length"),
        Some(content_length.as_str())
    );
    assert!(response.body.is_empty());

    let response = send(server.addr, "OPTIONS", "/users/1", &[], "").await;
    assert_eq!(response.status, 204);
    assert_eq!(response.header("allow"), Some("DELETE, GET, HEAD, OPTIONS"));
    assert!(response.body.is_empty());

    let response = send(server.addr, "PATCH", "/users/1", &[], "").await;
    assert_eq!(response.status, 405);
    assert_eq!(response.header("allow"), Some("DELETE, GET, HEAD, OPTIONS"));
    assert_eq!(response.json()["title"], "Method Not Allowed");

    let response = send(server.addr, "OPTIONS", "*", &[], "").await;
    assert_eq!(response.status, 204);
    assert_eq!(
        response.header("allow"),
        Some("DELETE, GET, HEAD, OPTIONS, POST")
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guards_layers_extensions_and_raw_routes_work() {
    let server = TestServer::start(build_app()).await;

    let response = send(server.addr, "GET", "/guarded", &[], "").await;
    assert_eq!(response.status, 401);
    assert_eq!(response.header("x-layer"), Some("applied"));
    assert_eq!(response.json()["title"], "Unauthorized");

    let response = send(
        server.addr,
        "GET",
        "/guarded",
        &[("X-Api-Key", "secret")],
        "",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("x-layer"), Some("applied"));
    assert_eq!(
        response.json(),
        serde_json::json!({
            "user": "admin",
            "layer": "from-layer",
            "greeting": "Ada",
        })
    );

    let response = send(server.addr, "GET", "/raw-absent", &[], "").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.json(), serde_json::json!(true));

    let response = send(
        server.addr,
        "GET",
        "/raw-route/7?q=1",
        &[("X-Test", "yes")],
        "",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("text/plain"));
    assert_eq!(response.body, "id=7;query=q=1;header=yes;greeting=Ada");

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handler_timeouts_and_panics_produce_problem_responses() {
    let server =
        TestServer::start(build_app().with_handler_timeout(Duration::from_millis(20))).await;

    let response = send(server.addr, "GET", "/slow", &[], "").await;
    assert_eq!(response.status, 504);
    assert_eq!(
        response.header("content-type"),
        Some("application/problem+json")
    );
    assert_eq!(response.json()["title"], "Gateway Timeout");

    let response = send(server.addr, "GET", "/users/42", &[], "").await;
    assert_eq!(response.status, 200);

    let response = send(server.addr, "GET", "/panic", &[], "").await;
    assert_eq!(response.status, 500);
    assert_eq!(response.json()["title"], "Internal Server Error");

    let response = send(server.addr, "GET", "/users/42", &[], "").await;
    assert_eq!(response.status, 200);

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_bind_exposes_readiness_and_graceful_shutdown() {
    let (server, handle) = build_app()
        .bind("127.0.0.1:0", ServerConfig::default())
        .await
        .unwrap();
    let addr = handle.local_addr();
    assert_eq!(addr, server.local_addr());

    let task = tokio::spawn(server.serve());
    let response = send(addr, "GET", "/raw", &[], "").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, "raw-body");

    handle.shutdown();
    let result = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("server shutdown timed out")
        .expect("server task panicked");
    result.expect("server returned an io error");
}

async fn unit_handler(_ctx: Ctx<(), ()>) -> NoContent {
    NoContent
}

#[test]
fn route_registration_validates_patterns_and_contracts() {
    let mut app = App::<()>::new(());
    assert!(matches!(
        app.get("/users/{id").input::<()>().handle(unit_handler),
        Err(RouteError::Pattern(_))
    ));

    let mut app = App::<()>::new(());
    app.get("/dup").input::<()>().handle(unit_handler).unwrap();
    let error = app
        .get("/dup")
        .input::<()>()
        .handle(unit_handler)
        .unwrap_err();
    assert!(matches!(error, RouteError::Conflict(_)));
    assert!(error.to_string().contains("already registered"));

    async fn get_by_id(_ctx: Ctx<GetUser, ()>) -> NoContent {
        NoContent
    }

    // A path parameter with no contract field is missing.
    let mut app = App::<()>::new(());
    let error = app
        .get("/users/{id}")
        .input::<()>()
        .handle(unit_handler)
        .unwrap_err();
    assert!(matches!(error, RouteError::PathContractMismatch { .. }));
    assert!(error.to_string().contains("missing"));

    // A contract path field on a route without parameters is unexpected.
    let mut app = App::<()>::new(());
    let error = app
        .get("/users")
        .input::<GetUser>()
        .handle(get_by_id)
        .unwrap_err();
    assert!(matches!(error, RouteError::PathContractMismatch { .. }));
    assert!(error.to_string().contains("unexpected"));
}

#[test]
fn input_derive_collects_all_field_errors() {
    let path = PathParams::new();
    let query = QueryParams::new();
    let raw = RawInput::new(&path, &query, b"");

    let errors = TwoRequired::decode(raw).unwrap_err();
    assert_eq!(errors.issues().len(), 2);
    assert_eq!(errors.issues()[0].pointer(), "#/query/first");
    assert_eq!(errors.issues()[0].code(), "missing");
    assert_eq!(errors.issues()[1].pointer(), "#/query/second");
    assert_eq!(errors.issues()[1].code(), "missing");

    let mut query = QueryParams::new();
    query.push("first", "1");
    query.push("second", "2");
    let raw = RawInput::new(&path, &query, b"");
    let value = TwoRequired::decode(raw).unwrap();
    assert_eq!((value.first, value.second), (1, 2));
}
