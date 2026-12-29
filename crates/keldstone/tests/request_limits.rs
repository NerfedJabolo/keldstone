#![cfg(feature = "request-limits")]

use std::sync::Arc;
use std::time::Duration;

use keldstone::{
    App, BodyLimit, ConcurrencyLimit, Ctx, RawCtx, RequestBodyError, ServerConfig, Text, Timeout,
};
use support::{TestServer, send};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::time::timeout;

mod support;

const IO_TIMEOUT: Duration = Duration::from_secs(2);

struct HoldState {
    entered: Notify,
    release: Notify,
}

async fn hold(ctx: Ctx<(), Arc<HoldState>>) -> Text<String> {
    ctx.state().entered.notify_one();
    ctx.state().release.notified().await;
    Text("ok".to_owned())
}

async fn slow(_ctx: Ctx<(), ()>) -> Text<String> {
    tokio::time::sleep(Duration::from_millis(200)).await;
    Text("late".to_owned())
}

async fn echo(_ctx: Ctx<(), ()>) -> Text<String> {
    Text("ok".to_owned())
}

async fn stream_length(ctx: RawCtx<()>) -> Result<Text<String>, RequestBodyError> {
    let body = ctx
        .request
        .body_stream
        .clone()
        .ok_or(RequestBodyError::Malformed)?;
    let bytes = body.read_to_end().await?;
    Ok(Text(bytes.len().to_string()))
}

async fn chunked_response(addr: std::net::SocketAddr, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut response = Vec::new();
    timeout(IO_TIMEOUT, stream.read_to_end(&mut response))
        .await
        .expect("chunked response timed out")
        .expect("chunked response read failed");
    String::from_utf8_lossy(&response).into_owned()
}

#[tokio::test]
async fn concurrency_limit_rejects_excess_requests_and_releases_permits() {
    let state = Arc::new(HoldState {
        entered: Notify::new(),
        release: Notify::new(),
    });
    let mut app = App::new(state.clone()).layer(ConcurrencyLimit::new(1));
    app.get("/hold").input::<()>().handle(hold).unwrap();
    let server = TestServer::start(app).await;
    let addr = server.addr;

    let first = tokio::spawn(async move { send(addr, "GET", "/hold", &[], b"").await });
    timeout(IO_TIMEOUT, state.entered.notified())
        .await
        .expect("first request entered the handler");

    let response = send(server.addr, "GET", "/hold", &[], b"").await;
    assert_eq!(response.status, 503);
    assert_eq!(response.header("retry-after"), Some("1"));

    state.release.notify_one();
    let response = timeout(IO_TIMEOUT, first).await.unwrap().unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"ok");

    state.release.notify_one();
    let response = tokio::spawn({
        let addr = server.addr;
        async move { send(addr, "GET", "/hold", &[], b"").await }
    });
    timeout(IO_TIMEOUT, state.entered.notified())
        .await
        .expect("second request entered the handler");
    state.release.notify_one();
    assert_eq!(
        timeout(IO_TIMEOUT, response).await.unwrap().unwrap().status,
        200
    );
    server.stop().await;
}

#[tokio::test]
async fn timeout_layer_returns_gateway_timeout() {
    let mut app = App::new(());
    app.get("/slow")
        .input::<()>()
        .layer(Timeout::new(Duration::from_millis(10)))
        .handle(slow)
        .unwrap();
    let server = TestServer::start(app).await;
    let response = send(server.addr, "GET", "/slow", &[], b"").await;
    assert_eq!(response.status, 504);
    assert_eq!(
        response.header_values("content-type").first().copied(),
        Some("application/problem+json")
    );
    server.stop().await;
}

#[tokio::test]
async fn body_limit_checks_declared_and_buffered_lengths() {
    let mut app = App::new(()).layer(BodyLimit::new(4));
    app.post("/echo").input::<()>().handle(echo).unwrap();
    let server = TestServer::start(app).await;

    let response = send(server.addr, "POST", "/echo", &[], b"hello").await;
    assert_eq!(response.status, 413);

    let response = send(server.addr, "POST", "/echo", &[], b"hi").await;
    assert_eq!(response.status, 200);

    let response = send(server.addr, "POST", "/echo", &[], b"").await;
    assert_eq!(response.status, 200);
    server.stop().await;
}

#[tokio::test]
async fn body_limit_budgets_unbounded_streaming_request_bodies() {
    let mut app = App::new(()).layer(BodyLimit::new(4));
    app.post("/stream")
        .stream_request_body()
        .handle_raw(stream_length)
        .unwrap();
    let server =
        TestServer::start_with_config(app, ServerConfig::default().with_streaming_request_bodies())
            .await;

    let response = chunked_response(
        server.addr,
        b"POST /stream HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nhell\r\n0\r\n\r\n",
    )
    .await;
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "response was {response:?}"
    );
    assert!(response.ends_with("\r\n\r\n4"), "response was {response:?}");

    let response = chunked_response(
        server.addr,
        b"POST /stream HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
    )
    .await;
    assert!(
        response.starts_with("HTTP/1.1 413"),
        "response was {response:?}"
    );
    server.stop().await;
}
