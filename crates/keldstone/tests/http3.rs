#![cfg(feature = "http3")]

use std::future::poll_fn;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Buf, Bytes};
use h3_quinn::quinn;
use http::header::{self, HeaderValue};
use http::{HeaderMap, HeaderName, Method, StatusCode};
use keldstone::{
    App, Ctx, Http3Config, Input, RawCtx, RequestBodyError, Response, ResponseBody, ServerConfig,
    Timeouts, TlsConfig, TransportConfig, Version,
};
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

const IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Input)]
struct UserInput {
    #[input(path)]
    id: String,
}

async fn user(ctx: Ctx<UserInput, ()>) -> Response {
    Response::new(StatusCode::OK, ctx.id.as_bytes().to_vec())
}

async fn scheme(ctx: RawCtx<()>) -> Response {
    Response::new(
        StatusCode::OK,
        ctx.request.scheme.as_str().as_bytes().to_vec(),
    )
}

async fn version(ctx: RawCtx<()>) -> Response {
    Response::new(
        StatusCode::OK,
        ctx.request.version.as_str().as_bytes().to_vec(),
    )
}

async fn authority(ctx: RawCtx<()>) -> Response {
    let authority = ctx
        .extensions()
        .get::<keldstone::RequestAuthority>()
        .map(|authority| authority.0.as_str())
        .unwrap_or("missing");
    Response::new(StatusCode::OK, authority.as_bytes().to_vec())
}

async fn echo(ctx: RawCtx<()>) -> Response {
    Response::new(StatusCode::OK, ctx.request.body.clone())
}

async fn trailers_echo(ctx: RawCtx<()>) -> Response {
    let request_trailer = ctx
        .request
        .trailers
        .get("x-request-trailer")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("missing");
    Response::new(
        StatusCode::OK,
        format!(
            "{}|{request_trailer}",
            String::from_utf8_lossy(&ctx.request.body)
        )
        .into_bytes(),
    )
    .with_trailer(
        HeaderName::from_static("x-response-trailer"),
        HeaderValue::from_static("from-response"),
    )
}

async fn stream_echo(ctx: RawCtx<()>) -> Response {
    let body = ctx
        .request
        .body_stream
        .clone()
        .expect("streaming route should have a body stream");
    let mut output = Vec::new();
    while let Some(chunk) = body.next_chunk().await.expect("body chunk") {
        output.extend_from_slice(&chunk);
    }
    Response::new(StatusCode::OK, output)
}

struct CancelState {
    started: Notify,
    dropped: Notify,
}

struct DropCancel(Arc<CancelState>);

impl Drop for DropCancel {
    fn drop(&mut self) {
        self.0.dropped.notify_one();
    }
}

async fn wait_for_cancel(ctx: RawCtx<Arc<CancelState>>) -> Response {
    ctx.state().started.notify_one();
    let _guard = DropCancel(Arc::clone(ctx.state()));
    std::future::pending::<()>().await;
    Response::new(StatusCode::OK, b"unreachable".as_slice())
}

async fn cancellation_echo(ctx: RawCtx<Arc<CancelState>>) -> Response {
    let body = ctx
        .request
        .body_stream
        .clone()
        .expect("streaming route should have a body stream");
    let mut output = Vec::new();
    loop {
        match body.next_chunk().await {
            Ok(Some(chunk)) => output.extend_from_slice(&chunk),
            Ok(None) => return Response::new(StatusCode::OK, output),
            Err(RequestBodyError::TooLarge) => {
                return Response::new(StatusCode::PAYLOAD_TOO_LARGE, b"too large".as_slice());
            }
            Err(RequestBodyError::TimedOut) => {
                return Response::new(StatusCode::REQUEST_TIMEOUT, b"timed out".as_slice());
            }
            Err(error) => {
                return Response::new(StatusCode::BAD_REQUEST, error.to_string().into_bytes());
            }
        }
    }
}

async fn cancellation_version(_ctx: RawCtx<Arc<CancelState>>) -> Response {
    Response::new(StatusCode::OK, b"HTTP/3".as_slice())
}

async fn streamed(_ctx: RawCtx<()>) -> Response {
    let chunks = futures_util::stream::iter(vec![
        Ok::<_, std::io::Error>(Bytes::from_static(b"ab")),
        Ok(Bytes::from_static(b"cde")),
    ]);
    Response::new(StatusCode::OK, ResponseBody::stream(chunks))
        .with_header(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))
}

async fn over_streamed(_ctx: RawCtx<()>) -> Response {
    let chunks = futures_util::stream::iter(vec![
        Ok::<_, std::io::Error>(Bytes::from_static(b"ab")),
        Ok(Bytes::from_static(b"cd")),
    ]);
    Response::new(StatusCode::OK, ResponseBody::stream(chunks)).with_content_length(3)
}

async fn under_streamed(_ctx: RawCtx<()>) -> Response {
    let chunks = futures_util::stream::iter(vec![
        Ok::<_, std::io::Error>(Bytes::from_static(b"ab")),
        Ok(Bytes::from_static(b"cd")),
    ]);
    Response::new(StatusCode::OK, ResponseBody::stream(chunks)).with_content_length(5)
}

async fn slow(ctx: RawCtx<Arc<Notify>>) -> Response {
    ctx.state().notify_one();
    tokio::time::sleep(Duration::from_millis(100)).await;
    Response::new(StatusCode::OK, b"slow".as_slice())
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.get("/users/{id}")
        .input::<UserInput>()
        .handle(user)
        .unwrap();
    app.get("/scheme").handle_raw(scheme).unwrap();
    app.get("/version").handle_raw(version).unwrap();
    app.get("/authority").handle_raw(authority).unwrap();
    app.post("/echo").handle_raw(echo).unwrap();
    app.post("/stream-echo")
        .stream_request_body()
        .handle_raw(stream_echo)
        .unwrap();
    app.post("/trailers").handle_raw(trailers_echo).unwrap();
    app.get("/stream").handle_raw(streamed).unwrap();
    app.get("/stream-over").handle_raw(over_streamed).unwrap();
    app.get("/stream-under").handle_raw(under_streamed).unwrap();
    app
}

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

fn transport(pki: &TestPki) -> TransportConfig {
    TransportConfig::new()
        .tls(
            TlsConfig::from_pem(pki.cert_pem.as_bytes(), pki.key_pem.as_bytes())
                .expect("load test certificate"),
        )
        .http3(Http3Config::new())
        .expect("HTTP/3 configuration")
}

fn server_config(streaming: bool) -> ServerConfig {
    let base = if streaming {
        ServerConfig::default().with_streaming_request_bodies()
    } else {
        ServerConfig::default()
    };
    ServerConfig {
        timeouts: Timeouts {
            shutdown_grace: Duration::from_secs(2),
            ..base.timeouts
        },
        ..base
    }
}

async fn start_server(
    config: ServerConfig,
    transport: TransportConfig,
) -> (
    SocketAddr,
    keldstone::ServerHandle,
    JoinHandle<std::io::Result<()>>,
) {
    let (server, handle) = app()
        .bind_transport("127.0.0.1:0", config, transport)
        .await
        .expect("bind HTTP/3 server");
    let addr = handle.local_addr();
    let task = tokio::spawn(server.serve());
    (addr, handle, task)
}

async fn start_slow_server(
    transport: TransportConfig,
) -> (
    SocketAddr,
    keldstone::ServerHandle,
    JoinHandle<std::io::Result<()>>,
    Arc<Notify>,
) {
    let started = Arc::new(Notify::new());
    let mut app = App::new(Arc::clone(&started));
    app.get("/slow").handle_raw(slow).unwrap();
    let (server, handle) = app
        .bind_transport("127.0.0.1:0", server_config(false), transport)
        .await
        .expect("bind HTTP/3 server");
    let addr = handle.local_addr();
    let task = tokio::spawn(server.serve());
    (addr, handle, task, started)
}

async fn start_streaming_cancel_server(
    config: ServerConfig,
    transport: TransportConfig,
) -> (
    SocketAddr,
    keldstone::ServerHandle,
    JoinHandle<std::io::Result<()>>,
    Arc<CancelState>,
) {
    let state = Arc::new(CancelState {
        started: Notify::new(),
        dropped: Notify::new(),
    });
    let mut app = App::new(Arc::clone(&state));
    app.post("/wait")
        .stream_request_body()
        .handle_raw(wait_for_cancel)
        .unwrap();
    app.post("/stream-echo")
        .stream_request_body()
        .handle_raw(cancellation_echo)
        .unwrap();
    app.get("/version")
        .handle_raw(cancellation_version)
        .unwrap();
    let (server, handle) = app
        .bind_transport("127.0.0.1:0", config, transport)
        .await
        .expect("bind HTTP/3 server");
    let addr = handle.local_addr();
    let task = tokio::spawn(server.serve());
    (addr, handle, task, state)
}

struct Client {
    endpoint: quinn::Endpoint,
    driver: JoinHandle<()>,
    send: h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>,
    authority: String,
}

impl Client {
    async fn connect(addr: SocketAddr, pki: &TestPki) -> Self {
        let mut roots = RootCertStore::empty();
        roots
            .add(pki.cert_der.clone())
            .expect("trust test certificate");
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut tls = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("rustls client versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let client_config = quinn::ClientConfig::new(Arc::new(
            quinn::crypto::rustls::QuicClientConfig::try_from(tls)
                .expect("QUIC client TLS configuration"),
        ));
        let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().expect("client address"))
            .expect("QUIC client endpoint");
        endpoint.set_default_client_config(client_config);
        let connection = timeout(
            IO_TIMEOUT,
            endpoint.connect(addr, "localhost").expect("QUIC connect"),
        )
        .await
        .expect("QUIC connect timed out")
        .expect("QUIC connect failed");
        let (mut driver, send) = h3::client::new(h3_quinn::Connection::new(connection))
            .await
            .expect("HTTP/3 client setup");
        let driver = tokio::spawn(async move {
            let _ = poll_fn(|cx| driver.poll_close(cx)).await;
        });
        Self {
            endpoint,
            driver,
            send,
            authority: format!("localhost:{}", addr.port()),
        }
    }

    async fn request(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&[u8]>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        self.request_with_headers(method, path, &[], body).await
    }

    async fn request_with_headers(
        &mut self,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut request = http::Request::builder()
            .method(method)
            .uri(format!("https://{}{}", self.authority, path))
            .body(())
            .expect("build HTTP/3 request");
        for (name, value) in headers {
            request.headers_mut().append(
                HeaderName::from_bytes(name.as_bytes()).expect("header name"),
                HeaderValue::from_str(value).expect("header value"),
            );
        }
        let mut stream = timeout(IO_TIMEOUT, self.send.send_request(request))
            .await
            .expect("HTTP/3 request deadline")
            .expect("send HTTP/3 request");
        if let Some(body) = body {
            timeout(IO_TIMEOUT, stream.send_data(Bytes::copy_from_slice(body)))
                .await
                .expect("HTTP/3 body deadline")
                .expect("send HTTP/3 body");
        }
        timeout(IO_TIMEOUT, stream.finish())
            .await
            .expect("HTTP/3 finish deadline")
            .expect("finish HTTP/3 request");
        let response = timeout(IO_TIMEOUT, stream.recv_response())
            .await
            .expect("HTTP/3 response deadline")
            .expect("receive HTTP/3 response");
        let status = response.status();
        let headers = response.headers().clone();
        let mut received = Vec::new();
        loop {
            let chunk = timeout(IO_TIMEOUT, stream.recv_data())
                .await
                .expect("HTTP/3 response body deadline")
                .expect("receive HTTP/3 response body");
            let Some(mut chunk) = chunk else {
                break;
            };
            let length = chunk.remaining();
            let chunk = chunk.copy_to_bytes(length);
            received.extend_from_slice(&chunk);
        }
        (status, headers, received)
    }

    async fn request_expect_stream_error(
        &mut self,
        method: Method,
        path: &str,
    ) -> (Option<StatusCode>, bool) {
        let request = http::Request::builder()
            .method(method)
            .uri(format!("https://{}{}", self.authority, path))
            .body(())
            .expect("build HTTP/3 request");
        let mut stream = timeout(IO_TIMEOUT, self.send.send_request(request))
            .await
            .expect("HTTP/3 request deadline")
            .expect("send HTTP/3 request");
        timeout(IO_TIMEOUT, stream.finish())
            .await
            .expect("HTTP/3 finish deadline")
            .expect("finish HTTP/3 request");
        let response = timeout(IO_TIMEOUT, stream.recv_response())
            .await
            .expect("HTTP/3 response deadline");
        let Ok(response) = response else {
            return (None, true);
        };
        let status = response.status();
        let mut saw_error = false;
        loop {
            match timeout(IO_TIMEOUT, stream.recv_data()).await {
                Err(_) => panic!("HTTP/3 response body deadline"),
                Ok(Ok(Some(mut chunk))) => {
                    let length = chunk.remaining();
                    let _ = chunk.copy_to_bytes(length);
                }
                Ok(Ok(None)) => break,
                Ok(Err(_)) => {
                    saw_error = true;
                    break;
                }
            }
        }
        (Some(status), saw_error)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.endpoint.close(0u32.into(), b"test done");
        self.driver.abort();
    }
}

async fn stop(handle: keldstone::ServerHandle, task: JoinHandle<std::io::Result<()>>) {
    handle.shutdown();
    timeout(IO_TIMEOUT, task)
        .await
        .expect("HTTP/3 server shutdown timed out")
        .expect("HTTP/3 server task panicked")
        .expect("HTTP/3 server returned an io error");
}

#[tokio::test]
async fn h3_request_and_response_trailers_round_trip() {
    let pki = test_pki();
    let (addr, handle, server) = start_server(server_config(false), transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;
    let request = http::Request::builder()
        .method(Method::POST)
        .uri(format!("https://{}/trailers", client.authority))
        .header("trailer", "x-request-trailer")
        .body(())
        .expect("build HTTP/3 trailer request");
    let mut stream = timeout(IO_TIMEOUT, client.send.send_request(request))
        .await
        .expect("HTTP/3 request deadline")
        .expect("send HTTP/3 request");
    timeout(IO_TIMEOUT, stream.send_data(Bytes::from_static(b"hello")))
        .await
        .expect("HTTP/3 body deadline")
        .expect("send HTTP/3 body");
    let mut request_trailers = HeaderMap::new();
    request_trailers.insert(
        HeaderName::from_static("x-request-trailer"),
        HeaderValue::from_static("from-request"),
    );
    timeout(IO_TIMEOUT, stream.send_trailers(request_trailers))
        .await
        .expect("HTTP/3 request trailer deadline")
        .expect("send HTTP/3 request trailers");
    timeout(IO_TIMEOUT, stream.finish())
        .await
        .expect("HTTP/3 finish deadline")
        .expect("finish HTTP/3 request");
    let response = timeout(IO_TIMEOUT, stream.recv_response())
        .await
        .expect("HTTP/3 response deadline")
        .expect("receive HTTP/3 response");
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = Vec::new();
    loop {
        let chunk = timeout(IO_TIMEOUT, stream.recv_data())
            .await
            .expect("HTTP/3 response body deadline")
            .expect("receive HTTP/3 response body");
        let Some(mut chunk) = chunk else {
            break;
        };
        let length = chunk.remaining();
        body.extend_from_slice(&chunk.copy_to_bytes(length));
    }
    let trailers = timeout(IO_TIMEOUT, stream.recv_trailers())
        .await
        .expect("HTTP/3 response trailer deadline")
        .expect("receive HTTP/3 response trailers")
        .expect("response trailers");
    assert_eq!(body, b"hello|from-request");
    assert_eq!(
        trailers
            .get("x-response-trailer")
            .and_then(|value| value.to_str().ok()),
        Some("from-response")
    );
    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_head_reports_the_get_length_without_a_body() {
    let pki = test_pki();
    let (addr, handle, server) = start_server(server_config(false), transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;

    let (status, headers, body) = client.request(Method::GET, "/users/123", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"123");
    let content_length = headers
        .get(header::CONTENT_LENGTH)
        .expect("GET content-length")
        .clone();

    let (status, headers, body) = client.request(Method::HEAD, "/users/123", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_LENGTH), Some(&content_length));
    assert!(body.is_empty());

    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_peer_cancel_drops_awaiting_streaming_handler() {
    let pki = test_pki();
    let (addr, handle, server, state) =
        start_streaming_cancel_server(server_config(true), transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;
    let request = http::Request::builder()
        .method(Method::POST)
        .uri(format!("https://{}/wait", client.authority))
        .body(())
        .expect("build HTTP/3 cancellation request");
    let mut stream = timeout(IO_TIMEOUT, client.send.send_request(request))
        .await
        .expect("HTTP/3 request deadline")
        .expect("send HTTP/3 request");
    timeout(IO_TIMEOUT, state.started.notified())
        .await
        .expect("streaming handler did not start");
    stream.stop_stream(h3::error::Code::H3_REQUEST_CANCELLED);
    drop(stream);
    timeout(IO_TIMEOUT, state.dropped.notified())
        .await
        .expect("peer cancellation did not drop the awaiting handler");

    let (status, _, body) = client.request(Method::GET, "/version", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"HTTP/3");

    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_streaming_clean_completion_returns_service_response() {
    let pki = test_pki();
    let (addr, handle, server, _state) =
        start_streaming_cancel_server(server_config(true), transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;
    let (status, _, body) = client
        .request(Method::POST, "/stream-echo", Some(b"streamed"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"streamed");

    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_streaming_local_body_limit_failure_reaches_handler() {
    let pki = test_pki();
    let mut config = server_config(true);
    config.limits.max_body_bytes = 4;
    let (addr, handle, server, _state) =
        start_streaming_cancel_server(config, transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;
    let (status, _, body) = client
        .request(Method::POST, "/stream-echo", Some(b"12345"))
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body, b"too large");

    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_streaming_body_read_timeout_reaches_handler() {
    let pki = test_pki();
    let mut config = server_config(true);
    config.timeouts.body_read = Duration::from_millis(80);
    let (addr, handle, server, _state) =
        start_streaming_cancel_server(config, transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;
    let request = http::Request::builder()
        .method(Method::POST)
        .uri(format!("https://{}/stream-echo", client.authority))
        .body(())
        .expect("build timed-out HTTP/3 request");
    let mut stream = timeout(IO_TIMEOUT, client.send.send_request(request))
        .await
        .expect("HTTP/3 request deadline")
        .expect("send HTTP/3 request");
    let response = timeout(IO_TIMEOUT, stream.recv_response())
        .await
        .expect("HTTP/3 timeout response deadline")
        .expect("receive HTTP/3 timeout response");
    assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
    drop(stream);

    drop(client);
    stop(handle, server).await;
}

#[test]
fn http3_requires_tls() {
    let error = match TransportConfig::new().http3(Http3Config::new()) {
        Ok(_) => panic!("HTTP/3 without TLS must be rejected"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}

#[tokio::test]
async fn h3_serves_typed_raw_and_streaming_routes() {
    let pki = test_pki();
    let (addr, handle, server) = start_server(server_config(false), transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;

    let (status, _, body) = client.request(Method::GET, "/users/42", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"42");

    let (status, _, body) = client.request(Method::GET, "/scheme", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"https");

    let (status, _, body) = client.request(Method::GET, "/version", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, Version::Http3.as_str().as_bytes());

    let (status, _, body) = client.request(Method::POST, "/echo", Some(b"hello")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"hello");

    let (status, headers, body) = client.request(Method::GET, "/stream", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .expect("content type")
            .as_bytes(),
        b"text/plain"
    );
    assert_eq!(body, b"abcde");

    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_streams_request_bodies_and_keeps_framework_buffering() {
    let pki = test_pki();
    let (addr, handle, server) = start_server(server_config(true), transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;

    let (status, _, body) = client
        .request(Method::POST, "/stream-echo", Some(b"streamed"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"streamed");

    let (status, _, body) = client.request(Method::GET, "/users/7", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"7");

    let (status, _, body) = client
        .request(Method::POST, "/echo", Some(b"buffered"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"buffered");

    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_enforces_the_configured_body_limit() {
    let pki = test_pki();
    let mut config = server_config(false);
    config.limits.max_body_bytes = 4;
    let (addr, handle, server) = start_server(config, transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;

    let (status, _, _) = client.request(Method::POST, "/echo", Some(b"12345")).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_uses_the_request_authority_extension() {
    let pki = test_pki();
    let (addr, handle, server) = start_server(server_config(false), transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;
    let expected = client.authority.clone();
    let (status, _, body) = client.request(Method::GET, "/authority", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(String::from_utf8(body).unwrap(), expected);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_validates_request_framing_headers_and_rejects_connection_fields() {
    let pki = test_pki();
    let (addr, handle, server) = start_server(server_config(false), transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;

    let bad_headers: &[(&[(&str, &str)], &str)] = &[
        (
            &[("content-length", "5"), ("content-length", "5")],
            "duplicate content-length",
        ),
        (&[("content-length", "abc")], "nonnumeric content-length"),
        (
            &[("content-length", "6")],
            "content-length larger than the body",
        ),
        (
            &[("content-length", "4")],
            "content-length smaller than the body",
        ),
        (&[("connection", "keep-alive")], "connection header"),
        (
            &[("transfer-encoding", "chunked")],
            "transfer-encoding header",
        ),
        (&[("te", "gzip")], "te other than trailers"),
    ];
    for (headers, label) in bad_headers {
        let (status, _, _) = client
            .request_with_headers(Method::POST, "/echo", headers, Some(b"hello"))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}");
    }

    let (status, _, body) = client
        .request_with_headers(
            Method::POST,
            "/echo",
            &[("te", "trailers"), ("content-length", "5")],
            Some(b"hello"),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"hello");

    let mut request = http::Request::builder()
        .method(Method::CONNECT)
        .uri(format!("https://{}/", client.authority))
        .body(())
        .expect("build extended CONNECT request");
    request
        .extensions_mut()
        .insert(h3::ext::Protocol::WEBSOCKET);
    let mut stream = timeout(IO_TIMEOUT, client.send.send_request(request))
        .await
        .expect("HTTP/3 request deadline")
        .expect("send HTTP/3 extended CONNECT request");
    timeout(IO_TIMEOUT, stream.finish())
        .await
        .expect("HTTP/3 finish deadline")
        .expect("finish HTTP/3 request");
    let response = timeout(IO_TIMEOUT, stream.recv_response())
        .await
        .expect("HTTP/3 response deadline")
        .expect("receive HTTP/3 response");
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);

    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_streaming_request_content_length_mismatch_reaches_handler() {
    let pki = test_pki();
    let (addr, handle, server, _state) =
        start_streaming_cancel_server(server_config(true), transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;

    let (status, _, body) = client
        .request_with_headers(
            Method::POST,
            "/stream-echo",
            &[("content-length", "6")],
            Some(b"hello"),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, b"request body ended early");

    let (status, _, body) = client
        .request_with_headers(
            Method::POST,
            "/stream-echo",
            &[("content-length", "4")],
            Some(b"hello"),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, b"malformed request body");

    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_declared_stream_length_mismatch_resets_only_that_stream() {
    let pki = test_pki();
    let (addr, handle, server) = start_server(server_config(false), transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;

    for path in ["/stream-over", "/stream-under"] {
        let (status, saw_error) = client.request_expect_stream_error(Method::GET, path).await;
        assert!(
            saw_error,
            "{path} must reset the stream on a length mismatch"
        );
        assert!(
            status.is_none() || status == Some(StatusCode::OK),
            "{path} response status was {status:?}"
        );
    }

    let (status, _, body) = client.request(Method::GET, "/version", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"HTTP/3");

    drop(client);
    stop(handle, server).await;
}

#[tokio::test]
async fn h3_keeps_tcp_tls_http11_fallback() {
    let pki = test_pki();
    let (addr, handle, server) = start_server(server_config(false), transport(&pki)).await;

    let mut roots = RootCertStore::empty();
    roots
        .add(pki.cert_der.clone())
        .expect("trust test certificate");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("rustls client versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let tcp = timeout(IO_TIMEOUT, TcpStream::connect(addr))
        .await
        .expect("TCP connect timed out")
        .expect("TCP connect failed");
    let mut stream = timeout(
        IO_TIMEOUT,
        TlsConnector::from(Arc::new(tls))
            .connect(ServerName::try_from("localhost").expect("server name"), tcp),
    )
    .await
    .expect("TLS connect timed out")
    .expect("TLS connect failed");
    stream
        .write_all(b"GET /version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("write HTTP/1.1 request");
    let mut response = Vec::new();
    timeout(IO_TIMEOUT, stream.read_to_end(&mut response))
        .await
        .expect("read HTTP/1.1 response timed out")
        .expect("read HTTP/1.1 response");
    let text = String::from_utf8(response).expect("HTTP/1.1 response text");
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text:?}");
    assert!(text.ends_with("HTTP/1.1"), "{text:?}");

    stop(handle, server).await;
}

#[tokio::test]
async fn h3_graceful_shutdown_drains_in_flight_request() {
    let pki = test_pki();
    let (addr, handle, server, started) = start_slow_server(transport(&pki)).await;
    let mut client = Client::connect(addr, &pki).await;
    let request = tokio::spawn(async move { client.request(Method::GET, "/slow", None).await });
    timeout(IO_TIMEOUT, started.notified())
        .await
        .expect("slow handler did not start");
    handle.shutdown();
    let (status, _, body) = timeout(IO_TIMEOUT, request)
        .await
        .expect("in-flight request timed out")
        .expect("request task panicked");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"slow");
    timeout(IO_TIMEOUT, server)
        .await
        .expect("HTTP/3 server shutdown timed out")
        .expect("HTTP/3 server task panicked")
        .expect("HTTP/3 server returned an io error");
}
