#![cfg(all(feature = "uds", unix))]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use http::{HeaderName, HeaderValue, StatusCode, header};
use keldstone::{
    App, Ctx, RawCtx, Response, ServerConfig, Text, UnixBindOptions, UnixServerHandle,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

static NEXT_PATH: AtomicU64 = AtomicU64::new(0);

struct TempSocket {
    path: PathBuf,
}

impl TempSocket {
    fn new(name: &str) -> Self {
        let id = NEXT_PATH.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "keldstone-uds-{}-{id}-{name}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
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
}

async fn send_unix(
    path: &Path,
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

    let exchange = async {
        let mut stream = UnixStream::connect(path).await.unwrap();
        stream.write_all(wire.as_bytes()).await.unwrap();
        if !body.is_empty() {
            stream.write_all(body).await.unwrap();
        }
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        raw
    };
    let raw = timeout(Duration::from_secs(2), exchange)
        .await
        .expect("unix response timed out");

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

async fn hello(_ctx: Ctx<(), ()>) -> Text<&'static str> {
    Text("hello over unix")
}

async fn echo_raw(ctx: RawCtx<()>) -> Response {
    let request = &ctx.request;
    let value = serde_json::json!({
        "method": request.method.as_str(),
        "target": request.target,
        "path": request.path,
        "query": request.query,
        "header": request.headers.get("x-test").and_then(|value| value.to_str().ok()),
        "body": String::from_utf8_lossy(&request.body),
        "peer_addr": request.peer_addr,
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

fn basic_app() -> App<()> {
    let mut app = App::new(());
    app.get("/hello").input::<()>().handle(hello).unwrap();
    app.post("/echo/{id}").handle_raw(echo_raw).unwrap();
    app
}

async fn start(
    app: App<()>,
    path: &Path,
    options: UnixBindOptions,
) -> (
    UnixServerHandle,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (server, handle) = app
        .bind_uds_with(path, ServerConfig::default(), options)
        .await
        .unwrap();
    let task = tokio::spawn(server.serve());
    (handle, task)
}

#[tokio::test]
async fn unix_server_serves_requests_reports_path_and_shuts_down() {
    let socket = TempSocket::new("serve");
    let (server, handle) = basic_app()
        .bind_uds(socket.path(), ServerConfig::default())
        .await
        .unwrap();
    assert_eq!(server.path(), Some(socket.path()));
    assert_eq!(server.local_addr().as_pathname(), Some(socket.path()));
    assert_eq!(handle.path(), Some(socket.path()));
    assert_eq!(handle.local_addr().as_pathname(), Some(socket.path()));
    let task = tokio::spawn(server.serve());

    let response = send_unix(socket.path(), "GET", "/hello", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"hello over unix");

    let response = send_unix(
        socket.path(),
        "POST",
        "/echo/7?q=1",
        &[("x-test", "present")],
        b"payload",
    )
    .await;
    assert_eq!(response.status, 201);
    assert_eq!(response.header("x-echo"), Some("yes"));
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["method"], "POST");
    assert_eq!(body["target"], "/echo/7?q=1");
    assert_eq!(body["path"], "/echo/7");
    assert_eq!(body["query"], "q=1");
    assert_eq!(body["header"], "present");
    assert_eq!(body["body"], "payload");
    assert_eq!(body["peer_addr"], serde_json::Value::Null);

    handle.shutdown();
    let result = timeout(Duration::from_secs(2), task)
        .await
        .expect("unix server shutdown timed out")
        .expect("unix server task panicked");
    result.expect("unix server returned an io error");
    assert!(!socket.path().exists(), "socket path should be cleaned up");
}

#[tokio::test]
async fn unix_bind_applies_default_and_explicit_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let default = TempSocket::new("default-mode");
    let (server, _handle) = basic_app()
        .bind_uds(default.path(), ServerConfig::default())
        .await
        .unwrap();
    let mode = std::fs::metadata(default.path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o660);
    drop(server);
    assert!(
        !default.path().exists(),
        "dropping an unserved server should remove its socket"
    );

    let custom = TempSocket::new("custom-mode");
    let options = UnixBindOptions::new().permissions(0o600);
    let (server, _handle) = basic_app()
        .bind_uds_with(custom.path(), ServerConfig::default(), options)
        .await
        .unwrap();
    let mode = std::fs::metadata(custom.path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    drop(server);
    assert!(!custom.path().exists());
}

#[tokio::test]
async fn unix_bind_refuses_to_replace_an_existing_path() {
    let socket = TempSocket::new("existing");
    std::fs::write(socket.path(), b"keep").unwrap();
    let error = basic_app()
        .bind_uds(socket.path(), ServerConfig::default())
        .await
        .err()
        .expect("existing paths must not be replaced");
    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    assert_eq!(std::fs::read(socket.path()).unwrap(), b"keep");
}

#[cfg(feature = "http3")]
#[tokio::test]
async fn unix_bind_rejects_http3_transport() {
    use keldstone::{Http3Config, TlsConfig, TransportConfig};
    use rcgen::{CertifiedKey, generate_simple_self_signed};

    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let cert_pem = cert.pem();
    let key_pem = signing_key.serialize_pem();
    let transport = TransportConfig::new()
        .tls(TlsConfig::from_pem(cert_pem.as_bytes(), key_pem.as_bytes()).unwrap())
        .http3(Http3Config::new())
        .unwrap();
    let socket = TempSocket::new("http3");
    let error = basic_app()
        .bind_uds_with(
            socket.path(),
            ServerConfig::default(),
            UnixBindOptions::new().transport(transport),
        )
        .await
        .err()
        .expect("HTTP/3 must be rejected on Unix-domain listeners");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert!(
        !socket.path().exists(),
        "a rejected UDS bind must not create a socket file"
    );
}

#[tokio::test]
async fn unix_cleanup_can_be_disabled() {
    let socket = TempSocket::new("no-cleanup");
    let (handle, task) = start(
        basic_app(),
        socket.path(),
        UnixBindOptions::new().cleanup(false),
    )
    .await;
    handle.shutdown();
    let result = timeout(Duration::from_secs(2), task)
        .await
        .expect("unix server shutdown timed out")
        .expect("unix server task panicked");
    result.expect("unix server returned an io error");
    assert!(
        socket.path().exists(),
        "cleanup(false) must leave the caller-owned socket path"
    );
}

#[tokio::test]
async fn unix_cleanup_does_not_remove_a_replaced_path() {
    let socket = TempSocket::new("replaced");
    let (handle, task) = start(basic_app(), socket.path(), UnixBindOptions::new()).await;
    std::fs::remove_file(socket.path()).unwrap();
    std::fs::write(socket.path(), b"replacement").unwrap();

    handle.shutdown();
    let result = timeout(Duration::from_secs(2), task)
        .await
        .expect("unix server shutdown timed out")
        .expect("unix server task panicked");
    result.expect("unix server returned an io error");
    assert_eq!(std::fs::read(socket.path()).unwrap(), b"replacement");
}

struct SlowState {
    started: Arc<Notify>,
}

async fn slow(ctx: Ctx<(), SlowState>) -> Text<&'static str> {
    ctx.state().started.notify_one();
    sleep(Duration::from_millis(50)).await;
    Text("finished")
}

#[tokio::test]
async fn unix_graceful_shutdown_drains_in_flight_responses() {
    let socket = TempSocket::new("drain");
    let started = Arc::new(Notify::new());
    let mut app = App::new(SlowState {
        started: Arc::clone(&started),
    });
    app.get("/slow").input::<()>().handle(slow).unwrap();
    let (server, handle) = app
        .bind_uds(socket.path(), ServerConfig::default())
        .await
        .unwrap();
    let serving = tokio::spawn(server.serve());
    let request_path = socket.path().to_path_buf();
    let request =
        tokio::spawn(async move { send_unix(&request_path, "GET", "/slow", &[], b"").await });

    timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("slow handler did not start");
    handle.shutdown();
    let response = timeout(Duration::from_secs(2), request)
        .await
        .expect("in-flight request timed out")
        .expect("request task panicked");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"finished");
    let result = timeout(Duration::from_secs(2), serving)
        .await
        .expect("unix server shutdown timed out")
        .expect("unix server task panicked");
    result.expect("unix server returned an io error");
    assert!(!socket.path().exists());
}
