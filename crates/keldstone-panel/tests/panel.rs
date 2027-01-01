use std::net::SocketAddr;
use std::time::Duration;

use keldstone::testing::TestServer;
use keldstone::{
    App, Ctx, Input, Json, JsonSchema, NdjsonStream, NoContent, RawCtx, StreamingBodyError,
    WebSocketSession,
};
use keldstone_panel::{Panel, PanelMountError};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SECRET: &str = "TOP-SECRET-STATE-VALUE";

#[derive(Input)]
struct UserInput {
    #[input(path)]
    id: u32,
}

#[derive(Serialize, JsonSchema)]
struct User {
    id: u32,
}

async fn get_user(ctx: Ctx<UserInput, &'static str>) -> Json<User> {
    Json(User { id: ctx.id })
}

async fn raw_route(_ctx: RawCtx<&'static str>) -> NoContent {
    NoContent
}

async fn unit_raw_route(_ctx: RawCtx<()>) -> NoContent {
    NoContent
}

fn app() -> App<&'static str> {
    let mut app = App::new(SECRET);
    app.get("/users/{id}")
        .name("user")
        .tag("users")
        .input::<UserInput>()
        .handle(get_user)
        .unwrap();
    app.get("/raw").handle_raw(raw_route).unwrap();
    app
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

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).expect("utf-8 response")
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("json response")
    }
}

async fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> RawResponse {
    let mut wire =
        format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    for (name, value) in headers {
        wire.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        wire.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    wire.push_str("\r\n");

    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream.write_all(wire.as_bytes()).await.expect("write");
    if !body.is_empty() {
        stream.write_all(body).await.expect("write body");
    }
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut raw))
        .await
        .expect("response timeout")
        .expect("read");
    let boundary = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response boundary");
    let head = String::from_utf8_lossy(&raw[..boundary]);
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .expect("status");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let mut response = RawResponse {
        status,
        headers,
        body: raw[boundary + 4..].to_vec(),
    };
    if response
        .header("transfer-encoding")
        .is_some_and(|value| value.eq_ignore_ascii_case("chunked"))
    {
        response.body = decode_chunked(&response.body);
    }
    response
}

fn decode_chunked(mut body: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::new();
    while let Some(line_end) = body.windows(2).position(|window| window == b"\r\n") {
        let Some(size) = std::str::from_utf8(&body[..line_end])
            .ok()
            .and_then(|line| usize::from_str_radix(line.trim(), 16).ok())
        else {
            break;
        };
        body = &body[line_end + 2..];
        if size == 0 || body.len() < size + 2 {
            break;
        }
        decoded.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
    decoded
}

#[tokio::test]
async fn panel_mount_serves_assets_catalog_meta_and_exports() {
    let mut app = app();
    Panel::new()
        .mount(&mut app, "/_keldstone")
        .expect("mount panel");
    let server = TestServer::start(app).await.expect("start server");

    let redirect = send(server.addr(), "GET", "/_keldstone", &[], b"").await;
    assert_eq!(redirect.status, 308);
    assert_eq!(redirect.header("location"), Some("/_keldstone/"));

    let index = send(server.addr(), "GET", "/_keldstone/", &[], b"").await;
    assert_eq!(index.status, 200);
    assert_eq!(
        index.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(index.header("cache-control"), Some("no-store"));
    assert_eq!(index.header("x-content-type-options"), Some("nosniff"));
    let csp = index.header("content-security-policy").expect("CSP");
    assert!(csp.contains("default-src 'self'"), "{csp}");
    assert!(csp.contains("script-src 'self'"), "{csp}");
    assert!(index.text().contains("assets/panel.js"));
    assert!(!index.text().contains("<style"));
    assert!(!index.text().contains("style="));
    assert!(!index.text().contains(SECRET));

    let script = send(
        server.addr(),
        "GET",
        "/_keldstone/assets/panel.js",
        &[],
        b"",
    )
    .await;
    assert_eq!(script.status, 200);
    assert_eq!(
        script.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert!(script.text().contains("modules/catalog.js"));
    assert!(script.text().contains("modules/observability.js"));

    let observability = send(
        server.addr(),
        "GET",
        "/_keldstone/assets/modules/observability.js",
        &[],
        b"",
    )
    .await;
    assert_eq!(observability.status, 200);
    assert!(observability.text().contains("parseMetricsText"));

    let css = send(
        server.addr(),
        "GET",
        "/_keldstone/assets/panel.css",
        &[],
        b"",
    )
    .await;
    assert_eq!(css.status, 200);
    assert_eq!(css.header("content-type"), Some("text/css; charset=utf-8"));

    let missing = send(
        server.addr(),
        "GET",
        "/_keldstone/assets/../Cargo.toml",
        &[],
        b"",
    )
    .await;
    assert_eq!(missing.status, 404);

    let meta = send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"").await;
    assert_eq!(meta.status, 200);
    let meta = meta.json();
    assert_eq!(meta["apiVersion"], 1);
    assert_eq!(meta["basePath"], "/_keldstone");
    assert_eq!(meta["exports"]["manifestV5"]["available"], true);
    assert!(!meta.to_string().contains(SECRET));

    let catalog = send(
        server.addr(),
        "GET",
        "/_keldstone/api/catalog.json",
        &[],
        b"",
    )
    .await;
    assert_eq!(catalog.status, 200);
    let catalog = catalog.json();
    let routes = catalog["routes"].as_array().expect("routes");
    assert_eq!(routes.len(), 2);
    assert!(routes.iter().all(|route| {
        !route["path"]
            .as_str()
            .unwrap_or_default()
            .starts_with("/_keldstone")
    }));
    assert!(routes.iter().any(|route| route["path"] == "/users/{id}"));
    assert!(routes.iter().any(|route| route["path"] == "/raw"));
    assert!(!catalog.to_string().contains(SECRET));

    let manifest = send(
        server.addr(),
        "GET",
        "/_keldstone/api/manifest-v5.json",
        &[],
        b"",
    )
    .await;
    assert_eq!(manifest.status, 200);
    assert_eq!(manifest.json()["version"], 5);
    assert_eq!(
        manifest.header("content-disposition"),
        Some("attachment; filename=\"manifest-v5.json\"")
    );
    assert!(!manifest.text().contains(SECRET));

    #[cfg(feature = "openapi")]
    {
        assert_eq!(meta["exports"]["openapi"]["available"], true);
        let openapi = send(
            server.addr(),
            "GET",
            "/_keldstone/api/openapi.json",
            &[],
            b"",
        )
        .await;
        assert_eq!(openapi.status, 200);
        assert_eq!(openapi.json()["openapi"], "3.1.0");
        assert!(!openapi.text().contains(SECRET));
    }
    #[cfg(not(feature = "openapi"))]
    {
        assert_eq!(meta["exports"]["openapi"]["available"], false);
        let openapi = send(
            server.addr(),
            "GET",
            "/_keldstone/api/openapi.json",
            &[],
            b"",
        )
        .await;
        assert_eq!(openapi.status, 404);
    }

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn panel_uses_absolute_form_authority_over_host() {
    let mut app = App::new(());
    Panel::new().mount(&mut app, "/_keldstone").expect("mount");
    let server = TestServer::start(app).await.expect("start server");

    let response = send(
        server.addr(),
        "GET",
        "http://evil.test/_keldstone/api/meta.json",
        &[],
        b"",
    )
    .await;
    assert_eq!(response.status, 403);

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn panel_accepts_loopback_http2_authority_without_host() {
    let mut app = App::new(());
    Panel::new().mount(&mut app, "/_keldstone").expect("mount");
    let (server, handle) = app
        .bind_transport(
            "127.0.0.1:0",
            keldstone::ServerConfig::default(),
            keldstone::TransportConfig::new().http2(keldstone::Http2Config::new()),
        )
        .await
        .expect("bind h2c");
    let addr = handle.local_addr();
    let server_task = tokio::spawn(server.serve());
    let tcp = TcpStream::connect(addr).await.expect("connect");
    let (mut client, connection) = h2::client::handshake(tcp).await.expect("h2 handshake");
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let request = keldstone::http::Request::builder()
        .method("GET")
        .uri(format!(
            "http://localhost:{}/_keldstone/api/meta.json",
            addr.port()
        ))
        .body(())
        .expect("h2 request");
    let (response, _) = client.send_request(request, true).expect("send request");
    let response = response.await.expect("h2 response");
    assert_eq!(response.status(), 200);

    let request = keldstone::http::Request::builder()
        .method("GET")
        .uri(format!(
            "http://evil.test:{}/_keldstone/api/meta.json",
            addr.port()
        ))
        .body(())
        .expect("h2 request");
    let (response, _) = client.send_request(request, true).expect("send request");
    let response = response.await.expect("h2 response");
    assert_eq!(response.status(), 403);

    handle.shutdown();
    let result = server_task.await.expect("server task panicked");
    result.expect("server returned an io error");
}

#[tokio::test]
async fn request_log_is_metadata_only_and_excludes_panel_and_secrets() {
    let mut app = app();
    Panel::new()
        .with_request_log(2)
        .mount(&mut app, "/_keldstone")
        .expect("mount panel");
    let server = TestServer::start(app).await.expect("start server");

    let response = send(
        server.addr(),
        "GET",
        "/users/1?token=TOP-SECRET-QUERY",
        &[("authorization", "Bearer TOP-SECRET-TOKEN")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);

    let log = send(
        server.addr(),
        "GET",
        "/_keldstone/api/requests.json",
        &[],
        b"",
    )
    .await;
    assert_eq!(log.status, 200);
    let body = log.text();
    assert!(!body.contains("TOP-SECRET-QUERY"), "{body}");
    assert!(!body.contains("TOP-SECRET-TOKEN"), "{body}");
    let json = log.json();
    let entries = json["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["method"], "GET");
    assert_eq!(entries[0]["path"], "/users/1");
    assert_eq!(entries[0]["status"], 200);
    assert!(entries[0].get("durationMs").is_some());
    assert!(entries[0].get("body").is_none());

    let again = send(
        server.addr(),
        "GET",
        "/_keldstone/api/requests.json",
        &[],
        b"",
    )
    .await;
    assert_eq!(again.json()["entries"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn request_log_handles_multibyte_paths_at_the_truncation_boundary() {
    let mut app = app();
    Panel::new()
        .with_request_log(16)
        .mount(&mut app, "/_keldstone")
        .expect("mount panel");
    let client = app.test_client();

    // A long unknown path must return 404, not fail while the request log
    // truncates it to 512 bytes. Cover 2-, 3-, and 4-byte characters with
    // byte 512 inside the character.
    for (character, width) in [('é', 2usize), ('€', 3), ('😀', 4)] {
        for split in 1..width {
            let path = format!("/{}{}", "a".repeat(511 - split), character);
            let response = client.get(&path).send().await.expect("request");
            assert_eq!(
                response.status(),
                404,
                "path with {character:?} split at {split} must not panic"
            );
        }
    }
}

#[tokio::test]
async fn metrics_view_is_missing_until_configured() {
    let mut app = app();
    Panel::new()
        .mount(&mut app, "/_keldstone")
        .expect("mount panel");
    let server = TestServer::start(app).await.expect("start server");

    let meta = send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"").await;
    assert_eq!(meta.status, 200);
    let meta = meta.json();
    assert_eq!(meta["features"]["metrics"]["configured"], false);
    #[cfg(feature = "metrics")]
    assert_eq!(meta["features"]["metrics"]["supported"], true);
    #[cfg(not(feature = "metrics"))]
    assert_eq!(meta["features"]["metrics"]["supported"], false);

    let response = send(server.addr(), "GET", "/_keldstone/api/metrics", &[], b"").await;
    assert_eq!(response.status, 404);
    server.shutdown().await.expect("shutdown");
}

#[cfg(feature = "metrics")]
#[tokio::test]
async fn metrics_view_exposes_route_template_prometheus_text() {
    let metrics = keldstone::Metrics::new();
    let mut app = app().with_metrics(metrics.clone());
    Panel::new()
        .with_request_log(4)
        .with_metrics(metrics)
        .mount(&mut app, "/_keldstone")
        .expect("mount panel");
    let server = TestServer::start(app).await.expect("start server");

    let meta = send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"").await;
    let meta = meta.json();
    assert_eq!(meta["features"]["metrics"]["supported"], true);
    assert_eq!(meta["features"]["metrics"]["configured"], true);

    let user = send(
        server.addr(),
        "GET",
        "/users/7?token=TOP-SECRET-QUERY",
        &[("authorization", "Bearer TOP-SECRET-TOKEN")],
        b"",
    )
    .await;
    assert_eq!(user.status, 200);

    let response = send(server.addr(), "GET", "/_keldstone/api/metrics", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.header("content-type"),
        Some("text/plain; version=0.0.4; charset=utf-8")
    );
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    let body = response.text();
    assert!(
        body.contains("# TYPE keldstone_http_requests_total counter"),
        "{body}"
    );
    assert!(
        body.contains(
            "keldstone_http_requests_total{method=\"GET\",route=\"/users/{id}\",status=\"200\"} 1"
        ),
        "{body}"
    );
    assert!(!body.contains("TOP-SECRET"), "{body}");
    assert!(!body.contains("/users/7"), "{body}");
    server.shutdown().await.expect("shutdown");
}

#[cfg(feature = "metrics")]
#[tokio::test]
async fn metrics_view_honors_the_panel_authorizer() {
    let metrics = keldstone::Metrics::new();
    let mut app = app().with_metrics(metrics.clone());
    Panel::new()
        .allow_remote()
        .authorize(|request, _extensions| {
            request
                .headers
                .get("x-panel-token")
                .and_then(|value| value.to_str().ok())
                == Some("secret")
        })
        .with_metrics(metrics)
        .mount(&mut app, "/_keldstone")
        .expect("mount panel");
    let server = TestServer::start(app).await.expect("start server");

    let user = send(server.addr(), "GET", "/users/1", &[], b"").await;
    assert_eq!(user.status, 200);

    let denied = send(server.addr(), "GET", "/_keldstone/api/metrics", &[], b"").await;
    assert_eq!(denied.status, 403);
    assert!(!denied.text().contains("keldstone_http_requests_total"));

    let allowed = send(
        server.addr(),
        "GET",
        "/_keldstone/api/metrics",
        &[("X-Panel-Token", "secret")],
        b"",
    )
    .await;
    assert_eq!(allowed.status, 200);
    assert_eq!(
        allowed.header("content-type"),
        Some("text/plain; version=0.0.4; charset=utf-8")
    );
    assert!(allowed.text().contains("route=\"/users/{id}\""));
    server.shutdown().await.expect("shutdown");
}

#[cfg(feature = "jobs")]
#[tokio::test]
async fn jobs_view_is_available_only_when_configured() {
    let mut app = app();
    Panel::new()
        .with_job_client(keldstone_jobs::JobClient::memory())
        .mount(&mut app, "/_keldstone")
        .expect("mount panel");
    let server = TestServer::start(app).await.expect("start server");
    let response = send(server.addr(), "GET", "/_keldstone/api/jobs.json", &[], b"").await;
    assert_eq!(response.status, 200);
    let json = response.json();
    assert_eq!(json["enabled"], true);
    assert!(json["jobs"].as_array().unwrap().is_empty());
    assert!(!response.text().contains(SECRET));
}

#[cfg(feature = "mail")]
#[tokio::test]
async fn mail_view_lists_safe_summaries() {
    let activity = keldstone_mail::MailActivity::new(8);
    let mailer = keldstone_mail::Mailer::new(keldstone_mail::MemoryTransport::new())
        .with_activity(activity.clone());
    let message = keldstone_mail::Message::new()
        .from("from@example.com")
        .to("to@example.com")
        .subject("Welcome")
        .text("body-secret");
    mailer.send_now(&message).await.unwrap();
    let mut app = app();
    Panel::new()
        .with_mail_activity(activity)
        .mount(&mut app, "/_keldstone")
        .expect("mount panel");
    let server = TestServer::start(app).await.expect("start server");
    let response = send(server.addr(), "GET", "/_keldstone/api/mail.json", &[], b"").await;
    assert_eq!(response.status, 200);
    let json = response.json();
    assert_eq!(json["enabled"], true);
    assert_eq!(json["messages"][0]["subject"], "Welcome");
    assert_eq!(json["messages"][0]["toCount"], 1);
    assert_eq!(json["messages"][0]["delivered"], true);
    assert!(!response.text().contains("body-secret"));
    assert!(!response.text().contains("to@example.com"));
}

#[tokio::test]
async fn panel_authorizer_and_default_unknown_peer_are_enforced() {
    let mut app = App::new(());
    Panel::new()
        .allow_remote()
        .authorize(|request, _extensions| {
            request
                .headers
                .get("x-panel-token")
                .and_then(|value| value.to_str().ok())
                == Some("secret")
        })
        .mount(&mut app, "/_keldstone")
        .expect("mount");
    let server = TestServer::start(app).await.expect("start");
    let denied = send(
        server.addr(),
        "GET",
        "/_keldstone/api/catalog.json",
        &[],
        b"",
    )
    .await;
    assert_eq!(denied.status, 403);
    let allowed = send(
        server.addr(),
        "GET",
        "/_keldstone/api/catalog.json",
        &[("X-Panel-Token", "secret")],
        b"",
    )
    .await;
    assert_eq!(allowed.status, 200);
    server.shutdown().await.expect("shutdown");

    let mut app = App::new(());
    Panel::new().mount(&mut app, "/_keldstone").expect("mount");
    let response = app
        .test_client()
        .get("/_keldstone/")
        .send()
        .await
        .expect("in-process request");
    assert_eq!(response.status().as_u16(), 403);

    let mut app = App::new(());
    Panel::new()
        .allow_remote()
        .mount(&mut app, "/_keldstone")
        .expect("mount");
    let response = app
        .test_client()
        .get("/_keldstone/")
        .send()
        .await
        .expect("in-process request");
    assert_eq!(response.status().as_u16(), 200);
}

#[tokio::test]
async fn manifest_failure_does_not_hide_the_route_catalog() {
    #[derive(Serialize, JsonSchema)]
    struct Bad {
        value: u64,
    }
    async fn bad(_ctx: Ctx<(), &'static str>) -> Json<Bad> {
        Json(Bad { value: 0 })
    }

    let mut app = App::new(SECRET);
    app.get("/bad").input::<()>().handle(bad).unwrap();
    Panel::new().mount(&mut app, "/_keldstone").expect("mount");
    let server = TestServer::start(app).await.expect("start");
    let meta = send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"").await;
    let meta = meta.json();
    assert_eq!(meta["exports"]["manifestV5"]["available"], false);
    assert!(meta["exports"]["manifestV5"]["error"].is_string());

    let catalog = send(
        server.addr(),
        "GET",
        "/_keldstone/api/catalog.json",
        &[],
        b"",
    )
    .await;
    assert_eq!(catalog.status, 200);
    let catalog = catalog.json();
    assert!(catalog["routes"][0]["contractError"].is_string());

    let manifest = send(
        server.addr(),
        "GET",
        "/_keldstone/api/manifest-v5.json",
        &[],
        b"",
    )
    .await;
    assert_eq!(manifest.status, 500);
    server.shutdown().await.expect("shutdown");
}

#[test]
fn invalid_paths_and_route_conflicts_are_reported() {
    let mut app = App::new(());
    assert!(matches!(
        Panel::new().mount(&mut app, "/"),
        Err(PanelMountError::InvalidPath(_))
    ));

    let mut app = App::new(());
    app.get("/_keldstone/")
        .handle_raw(unit_raw_route)
        .expect("route");
    assert!(matches!(
        Panel::new().mount(&mut app, "/_keldstone"),
        Err(PanelMountError::Route(_))
    ));
}

#[derive(Deserialize, JsonSchema)]
struct ClientMessage {
    text: String,
}

#[derive(Serialize, JsonSchema)]
struct ServerMessage {
    text: String,
}

async fn ws(mut session: WebSocketSession<(), &'static str, ClientMessage, ServerMessage>) {
    while let Ok(Some(message)) = session.recv().await {
        if session
            .send(ServerMessage { text: message.text })
            .await
            .is_err()
        {
            break;
        }
    }
}

#[derive(Deserialize, JsonSchema)]
struct StreamEvent {
    n: u32,
}

#[derive(Serialize, JsonSchema)]
struct StreamReply {
    count: u32,
}

async fn stream_events(
    _ctx: Ctx<(), &'static str>,
    mut body: NdjsonStream<StreamEvent>,
) -> Result<Json<StreamReply>, StreamingBodyError> {
    let mut count = 0;
    while let Some(event) = body.next().await? {
        count += event.n;
    }
    Ok(Json(StreamReply { count }))
}

#[tokio::test]
async fn panel_catalog_and_v5_manifest_include_websocket_and_streaming_routes() {
    let mut app = App::new(SECRET);
    app.websocket("/ws")
        .input::<()>()
        .messages::<ClientMessage, ServerMessage>()
        .handle(ws)
        .expect("websocket route");
    app.post("/stream")
        .input::<()>()
        .ndjson_body::<StreamEvent>()
        .handle(stream_events)
        .expect("streaming route");
    Panel::new()
        .mount(&mut app, "/_keldstone")
        .expect("mount panel");
    let server = TestServer::start(app).await.expect("start");

    let catalog = send(
        server.addr(),
        "GET",
        "/_keldstone/api/catalog.json",
        &[],
        b"",
    )
    .await;
    let catalog = catalog.json();
    let routes = catalog["routes"].as_array().expect("routes");
    let ws = routes
        .iter()
        .find(|route| route["path"] == "/ws")
        .expect("ws route");
    assert_eq!(ws["kind"], "websocket");
    assert!(ws["contract"]["websocket"]["clientMessage"].is_object());
    let stream = routes
        .iter()
        .find(|route| route["path"] == "/stream")
        .expect("stream route");
    assert_eq!(stream["kind"], "typed");
    assert_eq!(stream["contract"]["requestStream"]["format"], "ndjson");

    let manifest = send(
        server.addr(),
        "GET",
        "/_keldstone/api/manifest-v5.json",
        &[],
        b"",
    )
    .await;
    let manifest = manifest.json();
    let routes = manifest["routes"].as_array().expect("routes");
    assert!(routes.iter().any(|route| route["path"] == "/ws"));
    assert!(routes.iter().any(|route| route["path"] == "/stream"));
    assert!(!manifest.to_string().contains(SECRET));
    server.shutdown().await.expect("shutdown");
}
