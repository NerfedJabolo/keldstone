use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use futures_core::Stream;
use http::{Method, StatusCode};
use keldstone_http::{
    Limits, Request, Response, ResponseBody, ServerConfig, Service, Timeouts, serve,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore, watch};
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

static INFINITE_CHUNK: [u8; 16 * 1024] = [b'x'; 16 * 1024];

struct InfiniteStream {
    dropped: Arc<AtomicBool>,
}

impl Stream for InfiniteStream {
    type Item = std::io::Result<Bytes>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Ready(Some(Ok(Bytes::from_static(&INFINITE_CHUNK))))
    }
}

impl Drop for InfiniteStream {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

struct TestService {
    slow_started: Arc<Notify>,
    infinite_dropped: Arc<AtomicBool>,
    hold_started_count: Arc<AtomicUsize>,
    hold_release: Arc<Semaphore>,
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
            (_, b"/infinite") => {
                let stream = InfiniteStream {
                    dropped: Arc::clone(&self.infinite_dropped),
                };
                Response::new(StatusCode::OK, ResponseBody::stream(stream))
            }
            (_, b"/held") => {
                self.hold_started_count.fetch_add(1, Ordering::SeqCst);
                let _permit = self
                    .hold_release
                    .acquire()
                    .await
                    .expect("held-response release semaphore is open");
                Response::new(StatusCode::OK, b"held".as_slice())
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
    infinite_dropped: Arc<AtomicBool>,
    hold_started_count: Arc<AtomicUsize>,
    hold_release: Arc<Semaphore>,
}

impl RunningServer {
    async fn start(config: ServerConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown, shutdown_rx) = watch::channel(false);
        let slow_started = Arc::new(Notify::new());
        let infinite_dropped = Arc::new(AtomicBool::new(false));
        let hold_started_count = Arc::new(AtomicUsize::new(0));
        let hold_release = Arc::new(Semaphore::new(0));
        let service = TestService {
            slow_started: Arc::clone(&slow_started),
            infinite_dropped: Arc::clone(&infinite_dropped),
            hold_started_count: Arc::clone(&hold_started_count),
            hold_release: Arc::clone(&hold_release),
        };
        let task = tokio::spawn(serve(listener, Arc::new(service), config, shutdown_rx));
        Self {
            addr,
            shutdown,
            task: Some(task),
            slow_started,
            infinite_dropped,
            hold_started_count,
            hold_release,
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

#[tokio::test]
async fn h1_conn_013_graceful_shutdown_drains_a_batch_of_in_flight_requests() {
    let server = RunningServer::default_config().await;
    let mut streams = Vec::new();
    for _ in 0..4 {
        let mut stream = connect(&server).await;
        send(
            &mut stream,
            b"GET /held HTTP/1.1\r\nHost: example.com\r\n\r\n",
        )
        .await;
        streams.push(stream);
    }
    timeout(IO_TIMEOUT, async {
        while server.hold_started_count.load(Ordering::SeqCst) < 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("all in-flight handlers did not start");

    server.signal_shutdown();
    server.hold_release.add_permits(4);
    let readers = streams.into_iter().map(|mut stream| {
        tokio::spawn(async move {
            let (head, body) = read_response(&mut stream).await;
            expect_eof(&mut stream).await;
            (head, body)
        })
    });
    for reader in readers {
        let (head, body) = timeout(IO_TIMEOUT, reader)
            .await
            .expect("in-flight response reader timed out")
            .expect("response reader panicked");
        assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
        assert_eq!(body, b"held");
    }
    server.stop().await;
}

#[tokio::test]
async fn h1_resp_slow_reader_hits_write_timeout_and_drops_the_stream() {
    let server = RunningServer::start(ServerConfig {
        timeouts: Timeouts {
            write: Duration::from_millis(50),
            ..Timeouts::default()
        },
        ..ServerConfig::default()
    })
    .await;

    let mut slow = connect(&server).await;
    send(
        &mut slow,
        b"GET /infinite HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    timeout(IO_TIMEOUT, async {
        while !server.infinite_dropped.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("streaming response was not dropped after the write timeout");

    let mut healthy = connect(&server).await;
    send(
        &mut healthy,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n",
    )
    .await;
    let (head, body) = read_response(&mut healthy).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_eq!(body, b"one");
    drop(slow);
    server.stop().await;
}

#[tokio::test]
async fn h1_conn_006_closing_response_survives_pipelined_junk() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;

    let mut request =
        b"GET /one HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n".to_vec();
    // Far more pipelined bytes than the read-ahead window. Without a staged
    // close, closing the socket with this much unread input can trigger a TCP
    // reset that discards the response.
    request.extend(std::iter::repeat_n(b'A', 64 * 1024));
    stream.write_all(&request).await.unwrap();
    stream.shutdown().await.unwrap();

    let (head, body) = read_response(&mut stream).await;
    assert_eq!(body, b"one");
    assert!(head_contains(&head, "connection: close"));
    expect_eof(&mut stream).await;
}

#[tokio::test]
async fn h1_conn_010_framing_errors_never_reuse_the_connection() {
    let server = RunningServer::default_config().await;

    for request in [
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nContent-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\n".as_slice(),
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nContent-Length: 3\r\nContent-Length: 3\r\n\r\n",
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nContent-Length: abc\r\n\r\n",
        b"POST /echo HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked, gzip\r\n\r\n",
    ] {
        let (head, _) = error_exchange(&server, request).await;
        assert!(
            head.starts_with("HTTP/1.1 400 "),
            "expected 400 for {request:?}, got {head:?}"
        );
    }
}

#[tokio::test]
async fn h1_conn_012_connection_limit_applies_backpressure() {
    let server = RunningServer::start(ServerConfig {
        limits: Limits {
            max_connections: 1,
            ..Limits::default()
        },
        ..ServerConfig::default()
    })
    .await;

    let mut first = connect(&server).await;
    send(
        &mut first,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    let (_, body) = read_response(&mut first).await;
    assert_eq!(body, b"one");

    // The first connection is still open and owns the only permit.
    let mut second = connect(&server).await;
    send(
        &mut second,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    let early = timeout(Duration::from_millis(100), read_response(&mut second)).await;
    assert!(
        early.is_err(),
        "a connection above max_connections must wait, not be served"
    );

    drop(first);
    let (head, body) = timeout(IO_TIMEOUT, read_response(&mut second))
        .await
        .expect("second connection was not served after a permit was released");
    assert!(head.starts_with("HTTP/1.1 200 "));
    assert_eq!(body, b"one");
}

#[tokio::test]
async fn h1_err_004_oversized_fields_are_rejected_not_truncated() {
    let server = RunningServer::start(ServerConfig {
        limits: Limits {
            max_header_bytes: 24,
            ..Limits::default()
        },
        ..ServerConfig::default()
    })
    .await;

    let (head, _) = error_exchange(
        &server,
        b"GET / HTTP/1.1\r\nHost: example.com\r\nX: y\r\n\r\n",
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 431 "));
}

#[tokio::test]
async fn h1_eng_003_raw_service_seam_carries_fixed_and_streamed_responses() {
    let server = RunningServer::default_config().await;

    let mut fixed_stream = connect(&server).await;
    send(
        &mut fixed_stream,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    let (_, fixed_body) = read_response(&mut fixed_stream).await;
    assert_eq!(fixed_body, b"one");

    let mut stream_stream = connect(&server).await;
    send(
        &mut stream_stream,
        b"GET /stream HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n",
    )
    .await;
    let text = String::from_utf8(read_all(&mut stream_stream).await).unwrap();
    assert!(text.contains("transfer-encoding: chunked"));
    assert!(text.ends_with("2\r\nab\r\n3\r\ncde\r\n0\r\n\r\n"));
}

#[tokio::test]
async fn h1_resp_008_interim_response_is_followed_by_exactly_one_final_response() {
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

    // The connection is still framed correctly: this request's response is the
    // next one, not a duplicated final response.
    send(
        &mut stream,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    let (_, body) = read_response(&mut stream).await;
    assert_eq!(body, b"one");
}

#[tokio::test]
#[allow(deprecated)] // SO_LINGER with zero is the point: force an abortive RST.
async fn h1_resp_008_peer_reset_drops_the_response_stream() {
    let server = RunningServer::default_config().await;
    let mut stream = connect(&server).await;
    stream.set_linger(Some(Duration::ZERO)).unwrap();

    send(
        &mut stream,
        b"GET /infinite HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    // Let the response begin, then reset the connection with unread data.
    sleep(Duration::from_millis(20)).await;
    drop(stream);

    timeout(IO_TIMEOUT, async {
        while !server.infinite_dropped.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("response stream was not dropped after the peer reset");
}

#[tokio::test]
async fn h1_eng_004_randomized_wire_requests_do_not_kill_the_server() {
    let server = RunningServer::default_config().await;
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for case in 0..48u32 {
        let mut stream = connect(&server).await;
        let len = (next() % 200) as usize;
        let mut bytes = Vec::with_capacity(len + 48);
        if case % 2 == 0 {
            bytes.extend_from_slice(b"GET / HTTP/1.1\r\nHost: example.com\r\n");
        }
        for _ in 0..len {
            bytes.push((next() >> 32) as u8);
        }
        if case % 3 == 0 {
            bytes.extend_from_slice(b"\r\n\r\n");
        }

        let _ = stream.write_all(&bytes).await;
        let _ = stream.shutdown().await;

        let mut discard = [0u8; 1024];
        let _ = timeout(Duration::from_secs(1), async {
            loop {
                match stream.read(&mut discard).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        })
        .await;
    }

    // The server must still be alive and serving valid traffic.
    let mut client = connect(&server).await;
    send(
        &mut client,
        b"GET /one HTTP/1.1\r\nHost: example.com\r\n\r\n",
    )
    .await;
    let (_, body) = read_response(&mut client).await;
    assert_eq!(body, b"one");
}
