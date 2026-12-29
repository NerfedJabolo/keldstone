use std::net::SocketAddr;
use std::time::Duration;

use keldstone::{App, Ctx, Input, NoContent, ServerConfig, serve};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

#[derive(Input)]
struct BoundedInput {
    #[input(path, min = 1, max = 100)]
    id: u32,
    #[input(query, min = 1, max = 10)]
    page: Option<u32>,
    #[input(query, min_len = 2, max_len = 4)]
    tag: Option<String>,
    #[input(query, min_len = 1, max_len = 2)]
    ids: Vec<u32>,
    #[input(query, min = -1.5, max = 1.5)]
    ratio: Option<f64>,
    #[input(query, min = -5, max = 5)]
    offset: Option<i32>,
}

async fn bounded(ctx: Ctx<BoundedInput, ()>) -> NoContent {
    let _ = (
        ctx.id,
        ctx.page,
        ctx.tag.as_deref(),
        ctx.ids.len(),
        ctx.ratio,
        ctx.offset,
    );
    NoContent
}

struct TestServer {
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    handle: JoinHandle<std::io::Result<()>>,
}

impl TestServer {
    async fn start() -> Self {
        let mut app = App::new(());
        app.get("/items/{id}")
            .input::<BoundedInput>()
            .handle(bounded)
            .unwrap();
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
    body: Vec<u8>,
}

async fn get(addr: SocketAddr, target: &str) -> RawResponse {
    let request = format!("GET {target} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut raw))
        .await
        .expect("response timed out")
        .unwrap();
    let boundary = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header terminator");
    let body = raw[boundary + 4..].to_vec();
    let head = String::from_utf8_lossy(&raw[..boundary]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("status code");
    RawResponse { status, body }
}

async fn assert_issue(server: &TestServer, target: &str, pointer: &str, code: &str, message: &str) {
    let response = get(server.addr, target).await;
    assert_eq!(response.status, 400, "{target}");
    let problem: serde_json::Value =
        serde_json::from_slice(&response.body).expect("validation JSON");
    let issue = &problem["errors"][0];
    assert_eq!(issue["pointer"], pointer, "{target}");
    assert_eq!(issue["code"], code, "{target}");
    assert_eq!(issue["message"], message, "{target}");
}

#[tokio::test]
async fn scalar_constraints_accept_boundaries_and_skip_absent_options() {
    let server = TestServer::start().await;

    for target in [
        "/items/1?page=1&tag=ab&ids=1&ratio=-1.5",
        "/items/100?page=10&tag=abcd&ids=1&ids=2&ratio=1.5&offset=5",
        "/items/50?ids=1",
        "/items/50?tag=%C3%A9%C3%A9&ids=1&offset=-5",
    ] {
        let response = get(server.addr, target).await;
        assert_eq!(response.status, 204, "{target}");
        assert!(response.body.is_empty());
    }

    server.stop().await;
}

#[tokio::test]
async fn scalar_constraints_report_stable_codes_and_pointers() {
    let server = TestServer::start().await;

    assert_issue(
        &server,
        "/items/0?ids=1",
        "#/path/id",
        "minimum",
        "must be at least 1",
    )
    .await;
    assert_issue(
        &server,
        "/items/101?ids=1",
        "#/path/id",
        "maximum",
        "must be at most 100",
    )
    .await;
    assert_issue(
        &server,
        "/items/5?page=0&ids=1",
        "#/query/page",
        "minimum",
        "must be at least 1",
    )
    .await;
    assert_issue(
        &server,
        "/items/5?page=11&ids=1",
        "#/query/page",
        "maximum",
        "must be at most 10",
    )
    .await;
    assert_issue(
        &server,
        "/items/5?tag=a&ids=1",
        "#/query/tag",
        "min_length",
        "length must be at least 2",
    )
    .await;
    assert_issue(
        &server,
        "/items/5?tag=abcde&ids=1",
        "#/query/tag",
        "max_length",
        "length must be at most 4",
    )
    .await;
    assert_issue(
        &server,
        "/items/5?ids=1&ids=2&ids=3",
        "#/query/ids",
        "max_length",
        "length must be at most 2",
    )
    .await;
    assert_issue(
        &server,
        "/items/5?ratio=-2.0&ids=1",
        "#/query/ratio",
        "minimum",
        "must be at least -1.5",
    )
    .await;
    assert_issue(
        &server,
        "/items/5?ratio=2.0&ids=1",
        "#/query/ratio",
        "maximum",
        "must be at most 1.5",
    )
    .await;
    assert_issue(
        &server,
        "/items/5?offset=-6&ids=1",
        "#/query/offset",
        "minimum",
        "must be at least -5",
    )
    .await;

    let response = get(server.addr, "/items/5").await;
    assert_eq!(response.status, 400);
    let problem: serde_json::Value =
        serde_json::from_slice(&response.body).expect("validation JSON");
    assert_eq!(problem["errors"][0]["pointer"], "#/query/ids");
    assert_eq!(problem["errors"][0]["code"], "min_length");

    server.stop().await;
}
