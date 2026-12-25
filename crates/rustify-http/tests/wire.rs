use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_core::Stream;
use http::{Method, StatusCode};
use rustify_http::{
    Limits, Request, Response, ResponseBody, ServerConfig, Service, Timeouts, serve,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const IO_TIMEOUT: Duration = Duration::from_secs(2);

struct ChunkStream {
    chunks: VecDeque<Bytes>,
}

impl Stream for ChunkStream {
    type Item = std::io::Result<Bytes>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Ready(self.chunks.pop_front().map(Ok))
    }
}

struct TestService {
    slow_started: Arc<Notify>,
}

impl Service for TestService {
    async fn call<'a>(&'a self, request: Request<'a>) -> Response {
        match (request.method(), request.path()) {
            (&Method::POST, b"/echo") => Response::new(StatusCode::OK, request.body().to_vec()),
            (_, b"/one") => Response::new(StatusCode::OK, b"one".as_slice()),
            (_, b"/two") => Response::new(StatusCode::OK, b"two".as_slice()),
            (_, b"/stream") => {
                let stream = ChunkStream {
                    chunks: VecDeque::from([Bytes::from_static(b"ab"), Bytes::from_static(b"cde")]),
                };
                Response::new(StatusCode::OK, ResponseBody::stream(stream))
            }
            (_, b"/slow") => {
                self.slow_started.notify_one();
                sleep(Duration::from_millis(120)).await;
                Response::new(StatusCode::OK, b"slow".as_slice())
            }
            _ => Response::new(StatusCode::OK, b"hello".as_slice()),
        }
    }
}

struct RunningServer {
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: Option<JoinHandle<std::io::Result<()>>>,
    slow_started: Arc<Notify>,
}

impl RunningServer {
    async fn start(config: ServerConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown, shutdown_rx) = watch::channel(false);
        let slow_started = Arc::new(Notify::new());
        let service = TestService {
            slow_started: Arc::clone(&slow_started),
        };
        let task = tokio::spawn(serve(listener, Arc::new(service), config, shutdown_rx));
        Self {
            addr,
            shutdown,
            task: Some(task),
            slow_started,
        }
    }

    async fn default_config() -> Self {
        Self::start(ServerConfig::default()).await
    }

    fn signal_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }

    async fn stop(mut self) {
        self.signal_shutdown();
        if let Some(task) = self.task.take() {
            let result = timeout(IO_TIMEOUT, task)
                .await
                .expect("server shutdown timed out")
                .expect("server task panicked");
            result.expect("server returned an error");
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

async fn connect(server: &RunningServer) -> TcpStream {
    TcpStream::connect(server.addr).await.unwrap()
}

async fn send(stream: &mut TcpStream, bytes: &[u8]) {
    stream.write_all(bytes).await.unwrap();
    stream.flush().await.unwrap();
}

async fn read_response(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let read = async {
        let mut head = Vec::new();
        loop {
            let byte = stream.read_u8().await.unwrap();
            head.push(byte);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
        }

        let head = String::from_utf8(head).unwrap();
        let mut content_length = 0usize;
        for line in head.split("\r\n").skip(1) {
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                content_length = value.trim().parse().unwrap();
            }
        }

        let mut body = vec![0u8; content_length];
        stream.read_exact(&mut body).await.unwrap();
        (head, body)
    };

    timeout(IO_TIMEOUT, read)
        .await
        .expect("timed out reading response")
}

async fn read_all(stream: &mut TcpStream) -> Vec<u8> {
    let mut bytes = Vec::new();
    timeout(IO_TIMEOUT, stream.read_to_end(&mut bytes))
        .await
        .expect("timed out reading to EOF")
        .unwrap();
    bytes
}

async fn expect_eof(stream: &mut TcpStream) {
    let mut byte = [0u8; 1];
    let read = timeout(IO_TIMEOUT, stream.read(&mut byte))
        .await
        .expect("timed out waiting for EOF")
        .unwrap();
    assert_eq!(read, 0, "expected EOF, got byte {:02x?}", &byte[..read]);
}

async fn error_exchange(server: &RunningServer, request: &[u8]) -> (String, Vec<u8>) {
    let mut stream = connect(server).await;
    send(&mut stream, request).await;
    let response = read_response(&mut stream).await;
    expect_eof(&mut stream).await;
    response
}

fn head_contains(head: &str, value: &str) -> bool {
    head.split("\r\n")
        .skip(1)
        .any(|line| line.eq_ignore_ascii_case(value))
}

#[tokio::test]
async fn h1_conn_001_http11_keepalive_and_http10_close() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;

    send(
        &mut stream,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
    assert_eq!(body, b"one");
    assert!(!head.to_ascii_lowercase().contains("connection: close"));

    send(
        &mut stream,
        b"GET /two HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    let (_, body) = read_response(&mut stream).await;
    assert_eq!(body, b"two");

    let mut http10 = connect(&server).await;
    send(&mut http10, b"GET /one HTTP/1.0\r\n\r\n").await;
    let (head, body) = read_response(&mut http10).await;
    assert_eq!(body, b"one");
    assert!(head_contains(&head, "connection: close"));
    expect_eof(&mut http10).await;
}

#[tokio::test]
async fn h1_conn_002_pipelined_requests_are_answered_in_order() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;

    send(
        &mut stream,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\n\r\nGET /two HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;

    let (_, first) = read_response(&mut stream).await;
    let (_, second) = read_response(&mut stream).await;
    assert_eq!(first, b"one");
    assert_eq!(second, b"two");
}

#[tokio::test]
async fn h1_conn_004_request_body_is_consumed_before_the_next_request() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;

    send(
        &mut stream,
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\n\r\nhelloGET /two HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;

    let (_, first) = read_response(&mut stream).await;
    let (_, second) = read_response(&mut stream).await;
    assert_eq!(first, b"hello");
    assert_eq!(second, b"two");
}

#[tokio::test]
async fn h1_conn_005_connection_close_stops_pipelined_processing() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;

    send(
        &mut stream,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\nGET /two HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;

    let (head, body) = read_response(&mut stream).await;
    assert_eq!(body, b"one");
    assert!(head_contains(&head, "connection: close"));
    expect_eof(&mut stream).await;
}

#[tokio::test]
async fn h1_conn_007_expect_continue_is_sent_before_the_body_arrives() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;

    send(
        &mut stream,
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nContent-Length: 3\r\nExpect: 100-continue\r\n\r\n",
    )
    .await;

    let mut interim = [0u8; 25];
    timeout(IO_TIMEOUT, stream.read_exact(&mut interim))
        .await
        .expect("timed out waiting for 100 Continue")
        .unwrap();
    assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");

    send(&mut stream, b"abc").await;
    let (_, body) = read_response(&mut stream).await;
    assert_eq!(body, b"abc");
}

#[tokio::test]
async fn h1_body_010_expect_continue_is_ignored_for_http10() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;

    send(
        &mut stream,
        b"POST /echo HTTP/1.0\r\nContent-Length: 3\r\nExpect: 100-continue\r\n\r\nabc",
    )
    .await;

    let (head, body) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
    assert_eq!(body, b"abc");
    expect_eof(&mut stream).await;
}

#[tokio::test]
async fn h1_body_011_unknown_expectation_returns_417_and_closes() {
    let server = RunningServer::default_config().await;
    let (head, _) = error_exchange(
        &server,
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nContent-Length: 3\r\nExpect: something-else\r\n\r\n",
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 417 "));
    assert!(head_contains(&head, "connection: close"));
}

#[tokio::test]
async fn h1_body_009_truncated_body_closes_without_reusing_the_connection() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;
    send(
        &mut stream,
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nContent-Length: 10\r\n\r\nabc",
    )
    .await;
    stream.shutdown().await.unwrap();
    let bytes = read_all(&mut stream).await;
    assert!(
        !bytes.starts_with(b"HTTP/1.1 200"),
        "truncated body must not be served: {bytes:?}"
    );
}

#[tokio::test]
async fn h1_body_012_body_limit_applies_to_content_length_and_chunked() {
    let server = RunningServer::start(ServerConfig {
        limits: Limits {
            max_body_bytes: 3,
            ..Limits::default()
        },
        ..ServerConfig::default()
    })
    .await;

    let (head, _) = error_exchange(
        &server,
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nContent-Length: 4\r\n\r\n",
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 413 "));

    let (head, _) = error_exchange(
        &server,
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n0\r\n\r\n",
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 413 "));
}

#[tokio::test]
async fn h1_conn_008_client_half_close_still_gets_the_response() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;
    send(
        &mut stream,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    stream.shutdown().await.unwrap();

    let (_, body) = read_response(&mut stream).await;
    assert_eq!(body, b"one");
    expect_eof(&mut stream).await;
}

#[tokio::test]
async fn h1_err_001_error_responses_use_stable_statuses_and_close() {
    let server = RunningServer::default_config().await;

    let cases: &[(&[u8], &str)] = &[
        (b"GET / HTTP/1.1\r\n\r\n", "HTTP/1.1 400 "),
        (
            b"GET / HTTP/1.1\r\nHost: example.com\r\nBad Header: x\r\n\r\n",
            "HTTP/1.1 400 ",
        ),
        (
            b"GET / HTTP/1.1\r\nHost: example.com\r\nHost: example.com\r\n\r\n",
            "HTTP/1.1 400 ",
        ),
        (
            b"GET / HTTP/2.0\r\nHost: example.com\r\n\r\n",
            "HTTP/1.1 505 ",
        ),
        (
            b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com\r\n\r\n",
            "HTTP/1.1 501 ",
        ),
        (
            b"POST /echo HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
            "HTTP/1.1 501 ",
        ),
    ];

    for (request, expected) in cases {
        let (head, _) = error_exchange(&server, request).await;
        assert!(
            head.starts_with(expected),
            "expected {expected:?}, got {head:?}"
        );
        assert!(head_contains(&head, "connection: close"));
    }
}

#[tokio::test]
async fn h1_err_001_request_line_and_header_limits_map_to_414_and_431() {
    let server = RunningServer::start(ServerConfig {
        limits: Limits {
            max_request_line: 16,
            max_header_bytes: 24,
            ..Limits::default()
        },
        ..ServerConfig::default()
    })
    .await;

    let (head, _) = error_exchange(
        &server,
        b"GET /a/very/long/path HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 414 "));

    let (head, _) = error_exchange(
        &server,
        b"GET / HTTP/1.1\r\nHost: example.com\r\nX: y\r\n\r\n",
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 431 "));
}

#[tokio::test]
async fn chunked_request_is_decoded_before_the_next_request() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;

    send(
        &mut stream,
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n4;ext=1\r\nWiki\r\n5\r\npedia\r\n0\r\nX-Trailer: yes\r\n\r\nGET /two HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;

    let (_, first) = read_response(&mut stream).await;
    let (_, second) = read_response(&mut stream).await;
    assert_eq!(first, b"Wikipedia");
    assert_eq!(second, b"two");
}

#[tokio::test]
async fn h1_chunk_006_streaming_response_uses_chunked_framing() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;
    send(
        &mut stream,
        b"GET /stream HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n",
    )
    .await;

    let bytes = read_all(&mut stream).await;
    let text = String::from_utf8(bytes).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    assert!(head_contains(head, "transfer-encoding: chunked"));
    assert!(head_contains(head, "connection: close"));
    assert!(!head.to_ascii_lowercase().contains("content-length:"));
    assert_eq!(body, "2\r\nab\r\n3\r\ncde\r\n0\r\n\r\n");
}

#[tokio::test]
async fn h1_conn_009_phase_timeouts_are_enforced() {
    let server = RunningServer::start(ServerConfig {
        timeouts: Timeouts {
            header_read: Duration::from_millis(80),
            body_read: Duration::from_millis(80),
            keep_alive_idle: Duration::from_millis(80),
            ..Timeouts::default()
        },
        ..ServerConfig::default()
    })
    .await;

    // A request that has started but does not finish its head gets 408.
    let mut stream = connect(&server).await;
    send(&mut stream, b"GET /one HTTP/1.1\r\nHost: example.com\r\n").await;
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 408 "));
    expect_eof(&mut stream).await;

    // A body that stalls after its declared length gets 408.
    let mut stream = connect(&server).await;
    send(
        &mut stream,
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\n\r\nab",
    )
    .await;
    let (head, _) = read_response(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 408 "));
    expect_eof(&mut stream).await;

    // Idle wait before the first request closes silently.
    let mut stream = connect(&server).await;
    sleep(Duration::from_millis(160)).await;
    let mut byte = [0u8; 1];
    let read = timeout(IO_TIMEOUT, stream.read(&mut byte))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read, 0);

    // Idle wait between keep-alive requests also closes silently.
    let mut stream = connect(&server).await;
    send(
        &mut stream,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    let (_, body) = read_response(&mut stream).await;
    assert_eq!(body, b"one");
    sleep(Duration::from_millis(160)).await;
    let read = timeout(IO_TIMEOUT, stream.read(&mut byte))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read, 0);
}

#[tokio::test]
async fn h1_conn_011_graceful_shutdown_finishes_in_flight_and_closes_idle() {
    let server = RunningServer::default_config().await;

    let mut idle = connect(&server).await;
    send(&mut idle, b"GET /one HTTP/1.1\r\nHost: example.com\r\n\r\n").await;
    let (_, body) = read_response(&mut idle).await;
    assert_eq!(body, b"one");

    let mut slow = connect(&server).await;
    send(
        &mut slow,
        b"GET /slow HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    timeout(IO_TIMEOUT, server.slow_started.notified())
        .await
        .expect("slow handler did not start");

    server.signal_shutdown();

    expect_eof(&mut idle).await;
    let (head, body) = read_response(&mut slow).await;
    assert_eq!(body, b"slow");
    assert!(head_contains(&head, "connection: close"));
    expect_eof(&mut slow).await;

    server.stop().await;
}
