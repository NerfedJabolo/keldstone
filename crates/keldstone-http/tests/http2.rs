#![cfg(feature = "http2")]

use std::collections::VecDeque;
use std::future::poll_fn;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_core::Stream;
use h2::Reason;
use h2::client::SendRequest;
use http::header::{
    CONNECTION, CONTENT_LENGTH, DATE, EXPECT, HeaderName, HeaderValue, TRANSFER_ENCODING, UPGRADE,
};
use http::{HeaderMap, Method, Request as HttpRequest, StatusCode};
use keldstone_http::{
    Http2Config, Request, RequestBodyError, Response, ResponseBody, ServerConfig, Service,
    TransportConfig, serve_transport,
};
use tokio::io::AsyncReadExt;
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

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.chunks.pop_front().map(Ok))
    }
}

struct TestService {
    slow_started: Arc<Notify>,
}

impl Service for TestService {
    async fn call<'a>(&'a self, request: Request<'a>) -> Response {
        match (request.method(), request.path()) {
            (&Method::GET, b"/scheme") => Response::new(
                StatusCode::OK,
                request.scheme().as_str().as_bytes().to_vec(),
            ),
            (&Method::GET, b"/version") => Response::new(
                StatusCode::OK,
                request.version().as_str().as_bytes().to_vec(),
            ),
            (&Method::GET, b"/authority") => Response::new(
                StatusCode::OK,
                request.authority().unwrap_or_default().to_vec(),
            ),
            (&Method::POST, b"/echo") => Response::new(StatusCode::OK, request.body().to_vec()),
            (&Method::POST, b"/trailer-check") => Response::new(
                StatusCode::OK,
                if request.headers().get("x-trailer").is_none() {
                    b"no".as_slice()
                } else {
                    b"yes".as_slice()
                },
            ),
            (&Method::GET, b"/header-check") => {
                let value = request.headers().get("x-value").unwrap_or_default();
                let multis: Vec<&[u8]> = request
                    .headers()
                    .iter()
                    .filter(|header| header.name_eq_ignore_ascii_case("x-multi"))
                    .map(|header| header.value)
                    .collect();
                let ok = value == b"a b" && multis == [b"one".as_slice(), b"two".as_slice()];
                Response::new(
                    StatusCode::OK,
                    if ok {
                        b"ok".as_slice()
                    } else {
                        b"bad".as_slice()
                    },
                )
            }
            (&Method::OPTIONS, b"*") => Response::new(StatusCode::OK, b"options-star".as_slice()),
            (&Method::GET, b"/stream") => {
                let stream = ChunkStream {
                    chunks: VecDeque::from([Bytes::from_static(b"ab"), Bytes::from_static(b"cde")]),
                };
                Response::new(StatusCode::OK, ResponseBody::stream(stream))
            }
            (&Method::GET, b"/sized-stream") => {
                let stream = ChunkStream {
                    chunks: VecDeque::from([Bytes::from_static(b"ab"), Bytes::from_static(b"cde")]),
                };
                Response::new(StatusCode::OK, ResponseBody::stream(stream)).with_content_length(5)
            }
            (&Method::GET, b"/sized-stream-over") => {
                let stream = ChunkStream {
                    chunks: VecDeque::from([Bytes::from_static(b"ab"), Bytes::from_static(b"cde")]),
                };
                Response::new(StatusCode::OK, ResponseBody::stream(stream)).with_content_length(4)
            }
            (&Method::GET, b"/sized-stream-under") => {
                let stream = ChunkStream {
                    chunks: VecDeque::from([Bytes::from_static(b"ab"), Bytes::from_static(b"cde")]),
                };
                Response::new(StatusCode::OK, ResponseBody::stream(stream)).with_content_length(6)
            }
            (&Method::GET, b"/large") => {
                Response::new(StatusCode::OK, Bytes::from(vec![b'x'; 200_000]))
            }
            (&Method::GET, b"/empty") => Response::new(StatusCode::OK, ResponseBody::empty()),
            (&Method::GET, b"/large-stream") => {
                let stream = ChunkStream {
                    chunks: VecDeque::from([
                        Bytes::from(vec![b'a'; 70_000]),
                        Bytes::from(vec![b'b'; 70_000]),
                        Bytes::from(vec![b'c'; 70_000]),
                    ]),
                };
                Response::new(StatusCode::OK, ResponseBody::stream(stream))
            }
            (&Method::GET, b"/stream-error") => {
                let stream = ChunkStream {
                    chunks: VecDeque::from([Bytes::from_static(b"prefix")]),
                };
                let stream = ErrorStream(stream);
                Response::new(StatusCode::OK, ResponseBody::stream(stream))
            }
            (&Method::HEAD, b"/head") => {
                Response::new(StatusCode::OK, Bytes::from_static(b"body-not-sent"))
            }
            (&Method::GET, b"/no-content") => {
                Response::new(StatusCode::NO_CONTENT, Bytes::from_static(b"dropped"))
            }
            (&Method::GET, b"/not-modified") => {
                Response::new(StatusCode::NOT_MODIFIED, Bytes::from_static(b"dropped"))
            }
            (&Method::GET, b"/reset-content") => {
                Response::new(StatusCode::RESET_CONTENT, Bytes::from_static(b"dropped"))
            }
            (&Method::GET, b"/informational") => {
                Response::new(StatusCode::EARLY_HINTS, Bytes::from_static(b"dropped"))
            }
            (&Method::GET, b"/switching-protocols") => Response::new(
                StatusCode::SWITCHING_PROTOCOLS,
                Bytes::from_static(b"dropped"),
            ),
            (&Method::GET, b"/headers") => {
                let mut response = Response::new(StatusCode::OK, Bytes::from_static(b"ok"));
                let headers = response.headers_mut();
                headers.append(CONNECTION, HeaderValue::from_static("keep-alive"));
                headers.append(TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
                headers.append(UPGRADE, HeaderValue::from_static("websocket"));
                headers.append(DATE, HeaderValue::from_static("yesterday"));
                headers.append(CONTENT_LENGTH, HeaderValue::from_static("999"));
                headers.append(
                    HeaderName::from_static("x-kept"),
                    HeaderValue::from_static("yes"),
                );
                response
            }
            (&Method::GET, b"/slow") => {
                self.slow_started.notify_one();
                sleep(Duration::from_millis(150)).await;
                Response::new(StatusCode::OK, b"slow".as_slice())
            }
            (&Method::GET, b"/very-slow") => {
                self.slow_started.notify_one();
                sleep(Duration::from_secs(2)).await;
                Response::new(StatusCode::OK, b"very slow".as_slice())
            }
            _ => Response::new(StatusCode::OK, b"hello".as_slice()),
        }
    }
}

struct ErrorStream(ChunkStream);

impl Stream for ErrorStream {
    type Item = std::io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match Pin::new(&mut self.0).poll_next(cx) {
            Poll::Ready(Some(item)) => Poll::Ready(Some(item)),
            Poll::Ready(None) => Poll::Ready(Some(Err(std::io::Error::other("stream failure")))),
            Poll::Pending => Poll::Pending,
        }
    }
}

struct TestServer {
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<std::io::Result<()>>,
}

impl TestServer {
    async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = timeout(IO_TIMEOUT, self.task).await;
    }
}

async fn spawn_server<S>(
    transport: TransportConfig,
    config: ServerConfig,
    service: Arc<S>,
) -> TestServer
where
    S: Service + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test listener");
    let addr = listener.local_addr().expect("test listener address");
    let (shutdown, shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(serve_transport(
        listener,
        service,
        config,
        transport,
        shutdown_rx,
    ));
    TestServer {
        addr,
        shutdown,
        task,
    }
}

struct CancellationService {
    started: Arc<Notify>,
    dropped: Arc<Notify>,
}

struct DropNotify(Arc<Notify>);

impl Drop for DropNotify {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

impl Service for CancellationService {
    async fn call<'a>(&'a self, request: Request<'a>) -> Response {
        match request.path() {
            b"/stream-echo" => {
                let stream = request
                    .body_stream()
                    .expect("streaming route should have a body stream");
                let mut output = Vec::new();
                loop {
                    match stream.next_chunk().await {
                        Ok(Some(chunk)) => output.extend_from_slice(&chunk),
                        Ok(None) => return Response::new(StatusCode::OK, output),
                        Err(RequestBodyError::TooLarge) => {
                            return Response::new(
                                StatusCode::PAYLOAD_TOO_LARGE,
                                b"too large".as_slice(),
                            );
                        }
                        Err(RequestBodyError::TimedOut) => {
                            return Response::new(
                                StatusCode::REQUEST_TIMEOUT,
                                b"timed out".as_slice(),
                            );
                        }
                        Err(error) => {
                            return Response::new(
                                StatusCode::BAD_REQUEST,
                                error.to_string().into_bytes(),
                            );
                        }
                    }
                }
            }
            b"/stream-wait" => {
                self.started.notify_one();
                let _guard = DropNotify(Arc::clone(&self.dropped));
                std::future::pending::<()>().await;
                Response::new(StatusCode::OK, b"unreachable".as_slice())
            }
            b"/stream-wait-after-body" => {
                let stream = request
                    .body_stream()
                    .expect("streaming route should have a body stream");
                while let Some(_chunk) = stream.next_chunk().await.expect("body chunk") {}
                self.started.notify_one();
                let _guard = DropNotify(Arc::clone(&self.dropped));
                std::future::pending::<()>().await;
                Response::new(StatusCode::OK, b"unreachable".as_slice())
            }
            _ => Response::new(StatusCode::OK, b"HTTP/2".as_slice()),
        }
    }
}

async fn h2c_client(addr: SocketAddr) -> (SendRequest<Bytes>, JoinHandle<()>) {
    let tcp = TcpStream::connect(addr).await.expect("connect h2c");
    let (sender, connection) = h2::client::handshake(tcp).await.expect("h2c handshake");
    let task = tokio::spawn(async move {
        let _ = connection.await;
    });
    (sender, task)
}

async fn request(
    sender: &mut SendRequest<Bytes>,
    method: &str,
    uri: &str,
    body: Option<&[u8]>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    request_with_headers(sender, method, uri, body, &[]).await
}

async fn request_with_headers(
    sender: &mut SendRequest<Bytes>,
    method: &str,
    uri: &str,
    body: Option<&[u8]>,
    headers: &[(HeaderName, HeaderValue)],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = HttpRequest::builder()
        .method(method)
        .uri(uri)
        .body(())
        .expect("build h2 request");
    for (name, value) in headers {
        request.headers_mut().append(name.clone(), value.clone());
    }
    let (response, mut send) = sender
        .send_request(request, body.is_none())
        .expect("send h2 request");
    if let Some(body) = body {
        send.send_data(Bytes::copy_from_slice(body), true)
            .expect("send h2 request body");
    }
    let response = response.await.expect("h2 response");
    let status = response.status();
    let headers = response.headers().clone();
    let mut recv = response.into_body();
    let mut body = Vec::new();
    while let Some(chunk) = recv.data().await {
        let chunk = chunk.expect("read h2 response body");
        let len = chunk.len();
        body.extend_from_slice(&chunk);
        let _ = recv.flow_control().release_capacity(len);
    }
    (status, headers, body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_tls_003_004_req_003_h2c_serves_routes_and_options_asterisk() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());

    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/version"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"HTTP/2");

    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/scheme"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"http");

    let (status, _, body) = request(
        &mut sender,
        "POST",
        &format!("http://{authority}/echo"),
        Some(b"request body"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"request body");

    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/stream"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"abcde");

    let uri = http::Uri::builder()
        .scheme("http")
        .authority(authority.as_str())
        .path_and_query("*")
        .build()
        .expect("build OPTIONS * URI");
    let options = HttpRequest::builder()
        .method("OPTIONS")
        .uri(uri)
        .body(())
        .expect("build OPTIONS * request");
    let (response_future, _send) = sender
        .send_request(options, true)
        .expect("send OPTIONS * request");
    let response = response_future.await.expect("OPTIONS * response");
    assert_eq!(response.status(), StatusCode::OK);
    let mut recv = response.into_body();
    let mut body = Vec::new();
    while let Some(chunk) = recv.data().await {
        let chunk = chunk.expect("read OPTIONS * response body");
        let len = chunk.len();
        body.extend_from_slice(&chunk);
        let _ = recv.flow_control().release_capacity(len);
    }
    assert_eq!(body, b"options-star");

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_body_002_resp_004_stream_004_lim_002_flow_controlled_bodies() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());

    let expected: Vec<u8> = (0..200_000).map(|index| (index % 251) as u8).collect();
    let (status, _, body) = request(
        &mut sender,
        "POST",
        &format!("http://{authority}/echo"),
        Some(&expected),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, expected);

    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/large"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, vec![b'x'; 200_000]);

    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/large-stream"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.len(), 210_000);

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_resp_001_002_003_005_response_semantics_and_header_sanitizing() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let base = format!("http://{authority}");

    let (status, headers, body) = request(&mut sender, "HEAD", &format!("{base}/head"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(CONTENT_LENGTH).unwrap(), "13");
    assert!(body.is_empty());

    let (status, headers, body) =
        request(&mut sender, "GET", &format!("{base}/no-content"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!headers.contains_key(CONTENT_LENGTH));
    assert!(body.is_empty());

    let (status, headers, body) = request(&mut sender, "GET", &format!("{base}/empty"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(CONTENT_LENGTH).unwrap(), "0");
    assert!(body.is_empty());

    let (status, headers, body) =
        request(&mut sender, "GET", &format!("{base}/not-modified"), None).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(!headers.contains_key(CONTENT_LENGTH));
    assert!(body.is_empty());

    let (status, headers, body) =
        request(&mut sender, "GET", &format!("{base}/reset-content"), None).await;
    assert_eq!(status, StatusCode::RESET_CONTENT);
    assert_eq!(headers.get(CONTENT_LENGTH).unwrap(), "0");
    assert!(body.is_empty());

    let (status, _, body) =
        request(&mut sender, "GET", &format!("{base}/informational"), None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!body.is_empty());

    let (status, _, _) = request(
        &mut sender,
        "GET",
        &format!("{base}/switching-protocols"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);

    let (status, headers, body) =
        request(&mut sender, "GET", &format!("{base}/headers"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"ok");
    assert_eq!(headers.get("x-kept").unwrap(), "yes");
    assert!(!headers.contains_key(CONNECTION));
    assert!(!headers.contains_key(TRANSFER_ENCODING));
    assert!(!headers.contains_key(UPGRADE));
    assert_ne!(headers.get(DATE).unwrap(), "yesterday");
    assert_eq!(headers.get(CONTENT_LENGTH).unwrap(), "2");

    let (status, headers, body) =
        request(&mut sender, "GET", &format!("{base}/stream"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!headers.contains_key(CONTENT_LENGTH));
    assert_eq!(body, b"abcde");

    let (status, headers, body) =
        request(&mut sender, "GET", &format!("{base}/sized-stream"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(CONTENT_LENGTH).unwrap(), "5");
    assert_eq!(body, b"abcde");

    let (status, headers, body) =
        request(&mut sender, "HEAD", &format!("{base}/sized-stream"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(CONTENT_LENGTH).unwrap(), "5");
    assert!(body.is_empty());

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_tls_005_req_002_006_007_body_001_invalid_requests_and_limits() {
    let mut config = ServerConfig::default();
    config.limits.max_body_bytes = 16;
    config.limits.max_header_count = 3;
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        config,
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let base = format!("http://{authority}");

    let (status, _, _) = request_with_headers(
        &mut sender,
        "GET",
        &format!("{base}/version"),
        None,
        &[(
            HeaderName::from_static("host"),
            HeaderValue::from_static("other"),
        )],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _, _) = request_with_headers(
        &mut sender,
        "GET",
        &format!("{base}/version"),
        None,
        &[
            (
                HeaderName::from_static("x-one"),
                HeaderValue::from_static("1"),
            ),
            (
                HeaderName::from_static("x-two"),
                HeaderValue::from_static("2"),
            ),
            (
                HeaderName::from_static("x-three"),
                HeaderValue::from_static("3"),
            ),
            (
                HeaderName::from_static("x-four"),
                HeaderValue::from_static("4"),
            ),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE);

    let (status, _, _) = request(
        &mut sender,
        "GET",
        &format!("https://{authority}/version"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _, _) = request_with_headers(
        &mut sender,
        "GET",
        &format!("{base}/version"),
        None,
        &[(EXPECT, HeaderValue::from_static("something-else"))],
    )
    .await;
    assert_eq!(status, StatusCode::EXPECTATION_FAILED);

    let (status, _, _) = request(
        &mut sender,
        "POST",
        &format!("{base}/echo"),
        Some(b"0123456789abcdefX"),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    let oversized = HttpRequest::builder()
        .method("POST")
        .uri(format!("{base}/echo"))
        .header(CONTENT_LENGTH, "100")
        .body(())
        .expect("build declared-oversized h2 request");
    let (response_future, _send) = sender
        .send_request(oversized, false)
        .expect("send declared-oversized h2 request");
    let response = timeout(IO_TIMEOUT, response_future)
        .await
        .expect("declared-oversized response deadline")
        .expect("declared-oversized response");
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let (status, _, body) = request(&mut sender, "GET", &format!("{base}/version"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"HTTP/2");
    let (status, _, body) = request(&mut sender, "GET", &format!("{base}/authority"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, authority.as_bytes());

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_req_007_expect_100_continue_sends_informational_before_body() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let request = HttpRequest::builder()
        .method("POST")
        .uri(format!("http://{authority}/echo"))
        .header(EXPECT, "100-continue")
        .body(())
        .expect("build h2 request");
    let (response_future, mut send) = sender
        .send_request(request, false)
        .expect("send h2 request with expectation");
    let mut response_future = Box::pin(response_future);
    let informational = timeout(
        IO_TIMEOUT,
        poll_fn(|cx| response_future.as_mut().poll_informational(cx)),
    )
    .await
    .expect("informational response timeout")
    .expect("informational response")
    .expect("valid informational response");
    assert_eq!(informational.status(), StatusCode::CONTINUE);

    send.send_data(Bytes::from_static(b"after continue"), true)
        .expect("send h2 request body after 100");
    let response = response_future.await.expect("h2 final response");
    assert_eq!(response.status(), StatusCode::OK);
    let mut recv = response.into_body();
    let mut body = Vec::new();
    while let Some(chunk) = recv.data().await {
        let chunk = chunk.expect("read h2 response body");
        let len = chunk.len();
        body.extend_from_slice(&chunk);
        let _ = recv.flow_control().release_capacity(len);
    }
    assert_eq!(body, b"after continue");

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_body_003_request_trailers_are_drained_and_not_merged() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let request = HttpRequest::builder()
        .method("POST")
        .uri(format!("http://{authority}/trailer-check"))
        .body(())
        .expect("build h2 request with trailers");
    let (response_future, mut send) = sender
        .send_request(request, false)
        .expect("send h2 request with trailers");
    send.send_data(Bytes::from_static(b"body"), false)
        .expect("send h2 request data");
    let mut trailers = HeaderMap::new();
    trailers.insert("x-trailer", HeaderValue::from_static("value"));
    send.send_trailers(trailers)
        .expect("send h2 request trailers");
    let response = response_future.await.expect("h2 response");
    assert_eq!(response.status(), StatusCode::OK);
    let mut recv = response.into_body();
    let mut body = Vec::new();
    while let Some(chunk) = recv.data().await {
        let chunk = chunk.expect("read h2 response body");
        let len = chunk.len();
        body.extend_from_slice(&chunk);
        let _ = recv.flow_control().release_capacity(len);
    }
    assert_eq!(body, b"no");

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_body_004_stream_003_body_read_timeout_is_stream_local() {
    let mut config = ServerConfig::default();
    config.timeouts.body_read = Duration::from_millis(80);
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        config,
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let req = HttpRequest::builder()
        .method("POST")
        .uri(format!("http://{authority}/echo"))
        .body(())
        .expect("build h2 request");
    let (response_future, send) = sender
        .send_request(req, false)
        .expect("send h2 request without body");
    let response = timeout(IO_TIMEOUT, response_future)
        .await
        .expect("body timeout response deadline")
        .expect("body timeout response");
    assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
    drop(send);

    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/version"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"HTTP/2");

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_stream_002_lim_001_in_flight_limit_refuses_without_buffering() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(
            Http2Config::new()
                .max_in_flight_requests(1)
                .expect("valid HTTP/2 in-flight limit"),
        ),
        ServerConfig::default(),
        Arc::clone(&service),
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let first = HttpRequest::builder()
        .method("GET")
        .uri(format!("http://{authority}/slow"))
        .body(())
        .expect("build first h2 request");
    let (first_response, _first_send) = sender
        .send_request(first, true)
        .expect("send first h2 request");
    timeout(IO_TIMEOUT, service.slow_started.notified())
        .await
        .expect("slow request started");

    let (mut second_sender, second_connection_task) = h2c_client(server.addr).await;
    let second = HttpRequest::builder()
        .method("GET")
        .uri(format!("http://{authority}/version"))
        .body(())
        .expect("build second h2 request");
    let (second_response, _second_send) = second_sender
        .send_request(second, true)
        .expect("send second h2 request");
    let error = second_response
        .await
        .expect_err("second stream must be refused");
    assert_eq!(error.reason(), Some(Reason::REFUSED_STREAM));

    let first_response = first_response.await.expect("first h2 response");
    assert_eq!(first_response.status(), StatusCode::OK);

    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/version"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"HTTP/2");

    second_connection_task.abort();
    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_resp_006_stream_003_stream_error_resets_only_that_stream() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let req = HttpRequest::builder()
        .method("GET")
        .uri(format!("http://{authority}/stream-error"))
        .body(())
        .expect("build h2 request");
    let (response_future, _send) = sender
        .send_request(req, true)
        .expect("send h2 request for erroring stream");
    match response_future.await {
        Ok(response) => {
            let mut recv = response.into_body();
            let mut saw_error = false;
            while let Some(chunk) = recv.data().await {
                match chunk {
                    Ok(chunk) => {
                        let len = chunk.len();
                        let _ = recv.flow_control().release_capacity(len);
                    }
                    Err(error) => {
                        assert_eq!(error.reason(), Some(Reason::INTERNAL_ERROR));
                        saw_error = true;
                        break;
                    }
                }
            }
            assert!(saw_error, "response-stream failure must reset the stream");
        }
        Err(error) => {
            assert_eq!(error.reason(), Some(Reason::INTERNAL_ERROR));
        }
    }

    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/version"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"HTTP/2");

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_stream_004_declared_stream_length_mismatch_resets_only_that_stream() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());

    for path in ["/sized-stream-over", "/sized-stream-under"] {
        let req = HttpRequest::builder()
            .method("GET")
            .uri(format!("http://{authority}{path}"))
            .body(())
            .expect("build h2 request");
        let (response_future, _send) = sender
            .send_request(req, true)
            .expect("send h2 request for mismatched stream");
        match response_future.await {
            Ok(response) => {
                assert_eq!(response.status(), StatusCode::OK);
                let mut recv = response.into_body();
                let mut saw_error = false;
                while let Some(chunk) = recv.data().await {
                    match chunk {
                        Ok(chunk) => {
                            let len = chunk.len();
                            let _ = recv.flow_control().release_capacity(len);
                        }
                        Err(error) => {
                            assert_eq!(error.reason(), Some(Reason::INTERNAL_ERROR));
                            saw_error = true;
                            break;
                        }
                    }
                }
                assert!(
                    saw_error,
                    "{path} must reset the stream on a declared-length mismatch"
                );
            }
            Err(error) => assert_eq!(error.reason(), Some(Reason::INTERNAL_ERROR)),
        }
    }

    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/version"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"HTTP/2");

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_conn_005_idle_connection_closes_after_keep_alive_idle() {
    let mut config = ServerConfig::default();
    config.timeouts.keep_alive_idle = Duration::from_millis(80);
    config.timeouts.write = Duration::from_millis(500);
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        config,
        service,
    )
    .await;
    let tcp = TcpStream::connect(server.addr).await.expect("connect h2c");
    let (sender, connection) = h2::client::handshake(tcp).await.expect("h2c handshake");
    let connection_task = tokio::spawn(connection);
    let result = timeout(Duration::from_secs(1), connection_task).await;
    assert!(result.is_ok(), "idle connection was not closed");
    drop(sender);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_tls_006_conn_001_preface_handshake_timeout_closes_connection() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new()
            .http2(Http2Config::new())
            .handshake_timeout(Duration::from_millis(80)),
        ServerConfig::default(),
        service,
    )
    .await;
    let mut tcp = TcpStream::connect(server.addr).await.expect("connect h2c");
    let mut bytes = Vec::new();
    let _ = timeout(IO_TIMEOUT, tcp.read_to_end(&mut bytes))
        .await
        .expect("handshake timeout read deadline")
        .expect("read after handshake timeout");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_shut_001_graceful_shutdown_completes_in_flight_stream() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default(),
        Arc::clone(&service),
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let request = HttpRequest::builder()
        .method("GET")
        .uri(format!("http://{authority}/slow"))
        .body(())
        .expect("build slow h2 request");
    let (response_future, _send) = sender
        .send_request(request, true)
        .expect("send slow h2 request");
    timeout(IO_TIMEOUT, service.slow_started.notified())
        .await
        .expect("slow request started");

    server
        .shutdown
        .send(true)
        .expect("signal HTTP/2 server shutdown");
    let response = timeout(IO_TIMEOUT, response_future)
        .await
        .expect("in-flight HTTP/2 response did not complete")
        .expect("in-flight HTTP/2 response");
    assert_eq!(response.status(), StatusCode::OK);
    let mut recv = response.into_body();
    let mut body = Vec::new();
    while let Some(chunk) = recv.data().await {
        let chunk = chunk.expect("read h2 response body");
        let len = chunk.len();
        body.extend_from_slice(&chunk);
        let _ = recv.flow_control().release_capacity(len);
    }
    assert_eq!(body, b"slow");

    let server_result = timeout(IO_TIMEOUT, server.task)
        .await
        .expect("HTTP/2 server shutdown deadline")
        .expect("HTTP/2 server task");
    assert!(server_result.is_ok());
    connection_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_shut_002_shutdown_grace_aborts_stalled_streams() {
    let mut config = ServerConfig::default();
    config.timeouts.shutdown_grace = Duration::from_millis(100);
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        config,
        Arc::clone(&service),
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let request = HttpRequest::builder()
        .method("GET")
        .uri(format!("http://{authority}/very-slow"))
        .body(())
        .expect("build stalled h2 request");
    let (response_future, _send) = sender
        .send_request(request, true)
        .expect("send stalled h2 request");
    timeout(IO_TIMEOUT, service.slow_started.notified())
        .await
        .expect("stalled request started");

    server
        .shutdown
        .send(true)
        .expect("signal HTTP/2 server shutdown");
    let server_result = timeout(Duration::from_secs(1), server.task)
        .await
        .expect("shutdown grace must abort a stalled connection")
        .expect("HTTP/2 server task");
    assert!(server_result.is_ok());
    drop(response_future);
    connection_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_req_005_connect_requests_are_rejected() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let uri = authority
        .parse::<http::Uri>()
        .expect("authority-form CONNECT URI");
    let request = HttpRequest::builder()
        .method("CONNECT")
        .uri(uri)
        .body(())
        .expect("build CONNECT h2 request");
    let (response_future, _send) = sender
        .send_request(request, false)
        .expect("send CONNECT h2 request");
    let response = timeout(IO_TIMEOUT, response_future)
        .await
        .expect("CONNECT response deadline")
        .expect("CONNECT response");
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_req_004_008_header_values_and_duplicates_are_preserved() {
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let (status, _, body) = request_with_headers(
        &mut sender,
        "GET",
        &format!("http://{authority}/header-check"),
        None,
        &[
            (
                HeaderName::from_static("x-value"),
                HeaderValue::from_static(" a b "),
            ),
            (
                HeaderName::from_static("x-multi"),
                HeaderValue::from_static("one"),
            ),
            (
                HeaderName::from_static("x-multi"),
                HeaderValue::from_static("two"),
            ),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"ok");

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_lim_004_h1_only_limits_do_not_apply_to_http2() {
    let mut config = ServerConfig::default();
    config.limits.max_request_line = 1;
    config.limits.max_body_wire_bytes = 1;
    config.limits.max_chunk_line_bytes = 1;
    config.limits.max_trailer_bytes = 1;
    config.limits.max_leading_empty_lines = 0;
    let service = Arc::new(TestService {
        slow_started: Arc::new(Notify::new()),
    });
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        config,
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let (status, _, body) = request(
        &mut sender,
        "POST",
        &format!("http://{authority}/echo"),
        Some(b"body"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"body");
    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/version"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"HTTP/2");

    connection_task.abort();
    server.stop().await;
}

fn cancellation_service() -> (Arc<CancellationService>, Arc<Notify>, Arc<Notify>) {
    let started = Arc::new(Notify::new());
    let dropped = Arc::new(Notify::new());
    let service = Arc::new(CancellationService {
        started: Arc::clone(&started),
        dropped: Arc::clone(&dropped),
    });
    (service, started, dropped)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_streaming_peer_reset_cancels_awaiting_handler() {
    let (service, started, dropped) = cancellation_service();
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default().with_streaming_request_bodies(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let req = HttpRequest::builder()
        .method("POST")
        .uri(format!("http://{authority}/stream-wait"))
        .body(())
        .expect("build streaming h2 request");
    let (response, mut send) = sender
        .send_request(req, false)
        .expect("send streaming h2 request");
    timeout(IO_TIMEOUT, started.notified())
        .await
        .expect("streaming handler did not start");
    send.send_reset(Reason::CANCEL);
    drop(response);
    timeout(IO_TIMEOUT, dropped.notified())
        .await
        .expect("peer reset did not drop the awaiting handler");

    let (status, _, body) = request(
        &mut sender,
        "GET",
        &format!("http://{authority}/version"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"HTTP/2");

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_peer_reset_after_body_completion_cancels_handler() {
    let (service, started, dropped) = cancellation_service();
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default().with_streaming_request_bodies(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let req = HttpRequest::builder()
        .method("POST")
        .uri(format!("http://{authority}/stream-wait-after-body"))
        .body(())
        .expect("build h2 request");
    let (response, mut send) = sender.send_request(req, false).expect("send h2 request");
    send.send_data(Bytes::from_static(b"complete"), true)
        .expect("send complete h2 request body");
    timeout(IO_TIMEOUT, started.notified())
        .await
        .expect("handler did not start after body completion");
    send.send_reset(Reason::CANCEL);
    drop(response);
    timeout(IO_TIMEOUT, dropped.notified())
        .await
        .expect("peer reset after body completion did not drop the handler");

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_streaming_clean_completion_returns_service_response() {
    let (service, _started, _dropped) = cancellation_service();
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        ServerConfig::default().with_streaming_request_bodies(),
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());
    let (status, _, body) = request(
        &mut sender,
        "POST",
        &format!("http://{authority}/stream-echo"),
        Some(b"hello"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"hello");

    connection_task.abort();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_streaming_local_body_failures_still_reach_handler() {
    let (service, _started, _dropped) = cancellation_service();
    let mut config = ServerConfig::default().with_streaming_request_bodies();
    config.limits.max_body_bytes = 4;
    config.timeouts.body_read = Duration::from_millis(80);
    let server = spawn_server(
        TransportConfig::new().http2(Http2Config::new()),
        config,
        service,
    )
    .await;
    let (mut sender, connection_task) = h2c_client(server.addr).await;
    let authority = format!("localhost:{}", server.addr.port());

    let (status, _, body) = request(
        &mut sender,
        "POST",
        &format!("http://{authority}/stream-echo"),
        Some(b"12345"),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body, b"too large");

    let req = HttpRequest::builder()
        .method("POST")
        .uri(format!("http://{authority}/stream-echo"))
        .body(())
        .expect("build timed-out streaming h2 request");
    let (response_future, _send) = sender
        .send_request(req, false)
        .expect("send timed-out streaming h2 request");
    let response = timeout(IO_TIMEOUT, response_future)
        .await
        .expect("body timeout response deadline")
        .expect("body timeout response");
    assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);

    connection_task.abort();
    server.stop().await;
}

#[cfg(feature = "tls")]
mod tls_tests {
    use super::*;
    use keldstone_http::TlsConfig;
    use rcgen::{CertifiedKey, generate_simple_self_signed};
    use rustls::pki_types::{CertificateDer, ServerName};
    use rustls::{ClientConfig, RootCertStore};
    use tokio::io::AsyncWriteExt;
    use tokio_rustls::TlsConnector;
    use tokio_rustls::client::TlsStream;

    struct TestPki {
        cert_der: CertificateDer<'static>,
        cert_pem: String,
        key_pem: String,
    }

    fn test_pki() -> TestPki {
        let CertifiedKey { cert, signing_key } =
            generate_simple_self_signed(vec!["localhost".to_owned()])
                .expect("generate test certificate");
        TestPki {
            cert_der: cert.der().clone(),
            cert_pem: cert.pem(),
            key_pem: signing_key.serialize_pem(),
        }
    }

    fn tls_transport(pki: &TestPki, http2: Http2Config) -> TransportConfig {
        TransportConfig::new()
            .tls(
                TlsConfig::from_pem(pki.cert_pem.as_bytes(), pki.key_pem.as_bytes())
                    .expect("load test certificate"),
            )
            .http2(http2)
    }

    fn client_config(pki: &TestPki, alpn: &[&[u8]]) -> Arc<ClientConfig> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut roots = RootCertStore::empty();
        roots
            .add(pki.cert_der.clone())
            .expect("trust test certificate");
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("rustls client protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = alpn.iter().map(|value| value.to_vec()).collect();
        Arc::new(config)
    }

    async fn tls_connect(addr: SocketAddr, config: Arc<ClientConfig>) -> TlsStream<TcpStream> {
        let tcp = TcpStream::connect(addr).await.expect("connect TLS");
        let connector = TlsConnector::from(config);
        let server_name = ServerName::try_from("localhost").expect("server name");
        timeout(IO_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .expect("TLS handshake timeout")
            .expect("TLS handshake")
    }

    async fn h2_tls_client(
        addr: SocketAddr,
        pki: &TestPki,
    ) -> (SendRequest<Bytes>, JoinHandle<()>) {
        let stream = tls_connect(addr, client_config(pki, &[b"h2", b"http/1.1"])).await;
        assert_eq!(stream.get_ref().1.alpn_protocol(), Some(b"h2".as_slice()));
        let (sender, connection) = h2::client::handshake(stream)
            .await
            .expect("h2 TLS handshake");
        let task = tokio::spawn(async move {
            let _ = connection.await;
        });
        (sender, task)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn h2_tls_001_003_h2_over_tls_negotiates_h2_and_uses_https_scheme() {
        let pki = test_pki();
        let service = Arc::new(TestService {
            slow_started: Arc::new(Notify::new()),
        });
        let server = spawn_server(
            tls_transport(&pki, Http2Config::new()),
            ServerConfig::default(),
            service,
        )
        .await;
        let (mut sender, connection_task) = h2_tls_client(server.addr, &pki).await;
        let authority = format!("localhost:{}", server.addr.port());
        let (status, _, body) = request(
            &mut sender,
            "GET",
            &format!("https://{authority}/scheme"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"https");
        let (status, _, body) = request(
            &mut sender,
            "GET",
            &format!("https://{authority}/version"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"HTTP/2");
        connection_task.abort();
        server.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn h2_tls_001_http2_listener_serves_http11_fallback() {
        let pki = test_pki();
        let service = Arc::new(TestService {
            slow_started: Arc::new(Notify::new()),
        });
        let server = spawn_server(
            tls_transport(&pki, Http2Config::new()),
            ServerConfig::default(),
            service,
        )
        .await;
        let mut stream = tls_connect(server.addr, client_config(&pki, &[b"http/1.1"])).await;
        assert_eq!(
            stream.get_ref().1.alpn_protocol(),
            Some(b"http/1.1".as_slice())
        );
        stream
            .write_all(b"GET /version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("write H1 request");
        let mut response = Vec::new();
        timeout(IO_TIMEOUT, stream.read_to_end(&mut response))
            .await
            .expect("read H1 response timeout")
            .expect("read H1 response");
        let response = String::from_utf8(response).expect("ASCII H1 response");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response:?}");
        assert!(response.ends_with("HTTP/1.1"), "{response:?}");
        server.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn h2_tls_002_no_alpn_uses_h1_and_unsupported_alpn_fails() {
        let pki = test_pki();
        let service = Arc::new(TestService {
            slow_started: Arc::new(Notify::new()),
        });
        let server = spawn_server(
            tls_transport(&pki, Http2Config::new()),
            ServerConfig::default(),
            service,
        )
        .await;

        let mut stream = tls_connect(server.addr, client_config(&pki, &[])).await;
        assert_eq!(stream.get_ref().1.alpn_protocol(), None);
        stream
            .write_all(b"GET /version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("write H1 request without ALPN");
        let mut response = Vec::new();
        timeout(IO_TIMEOUT, stream.read_to_end(&mut response))
            .await
            .expect("read H1 response timeout")
            .expect("read H1 response");
        let response = String::from_utf8(response).expect("ASCII H1 response");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response:?}");
        assert!(response.ends_with("HTTP/1.1"), "{response:?}");

        let tcp = TcpStream::connect(server.addr)
            .await
            .expect("connect TLS with unsupported ALPN");
        let connector = TlsConnector::from(client_config(&pki, &[b"h3"]));
        let server_name = ServerName::try_from("localhost").expect("server name");
        let handshake = timeout(IO_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .expect("unsupported ALPN handshake deadline");
        assert!(
            handshake.is_err(),
            "an unsupported ALPN selection must fail the handshake"
        );

        server.stop().await;
    }
}
