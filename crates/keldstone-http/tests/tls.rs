#![cfg(feature = "tls")]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_core::Stream;
use http::{Method, StatusCode};
use keldstone_http::{
    Request, Response, ResponseBody, ServerConfig, Service, TlsConfig, TransportConfig,
    serve_transport,
};
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{
    ClientConfig, ProtocolVersion, RootCertStore, ServerConfig as RustlsServerConfig,
    SupportedProtocolVersion,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

const IO_TIMEOUT: Duration = Duration::from_secs(2);
const ALPN_H1: &[u8] = b"http/1.1";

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
            (&Method::POST, b"/echo") => Response::new(StatusCode::OK, request.body().to_vec()),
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
            (_, b"/one") => Response::new(StatusCode::OK, b"one".as_slice()),
            _ => Response::new(StatusCode::OK, b"hello".as_slice()),
        }
    }
}

struct TestPki {
    cert_der: CertificateDer<'static>,
    cert_pem: String,
    key_pem: String,
    rustls_server_config: Arc<RustlsServerConfig>,
}

fn test_pki() -> TestPki {
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()])
            .expect("generate test certificate");
    let cert_der = cert.der().clone();
    let cert_pem = cert.pem();
    let key_pem = signing_key.serialize_pem();
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(signing_key.serialize_der()));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let rustls_server_config = RustlsServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("rustls protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .expect("rustls test server configuration");

    TestPki {
        cert_der,
        cert_pem,
        key_pem,
        rustls_server_config: Arc::new(rustls_server_config),
    }
}

fn tls_transport(pki: &TestPki) -> TransportConfig {
    TransportConfig::new().tls(
        TlsConfig::from_pem(pki.cert_pem.as_bytes(), pki.key_pem.as_bytes())
            .expect("load test certificate"),
    )
}

fn client_config(pki: &TestPki, trusted: bool) -> Arc<ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("rustls client protocol versions");
    client_config_from_builder(builder, pki, trusted)
}

fn client_config_with_versions(
    pki: &TestPki,
    versions: &[&'static SupportedProtocolVersion],
    trusted: bool,
) -> Arc<ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .expect("rustls client protocol versions");
    client_config_from_builder(builder, pki, trusted)
}

fn client_config_from_builder(
    builder: rustls::ConfigBuilder<ClientConfig, rustls::WantsVerifier>,
    pki: &TestPki,
    trusted: bool,
) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    if trusted {
        roots
            .add(pki.cert_der.clone())
            .expect("trust test certificate");
    }
    let mut config = builder.with_root_certificates(roots).with_no_client_auth();
    config.alpn_protocols = vec![ALPN_H1.to_vec()];
    Arc::new(config)
}

async fn try_connect_tls(
    addr: SocketAddr,
    config: Arc<ClientConfig>,
) -> Result<TlsStream<TcpStream>, Box<dyn std::error::Error + Send + Sync>> {
    let tcp = TcpStream::connect(addr).await?;
    let connector = TlsConnector::from(config);
    let server_name = ServerName::try_from("localhost")?;
    Ok(connector.connect(server_name, tcp).await?)
}

async fn connect_tls(addr: SocketAddr, config: Arc<ClientConfig>) -> TlsStream<TcpStream> {
    timeout(IO_TIMEOUT, try_connect_tls(addr, config))
        .await
        .expect("TLS connect timed out")
        .expect("TLS connection failed")
}

async fn read_response<S>(stream: &mut S) -> (String, Vec<u8>)
where
    S: AsyncRead + Unpin,
{
    let mut head = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        timeout(IO_TIMEOUT, stream.read_exact(&mut byte))
            .await
            .expect("timed out reading response head")
            .expect("failed to read response head");
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
    }

    let head = String::from_utf8(head).expect("ASCII response head");
    let mut content_length = 0usize;
    for line in head.split("\r\n").skip(1) {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().expect("valid content length");
        }
    }
    let mut body = vec![0u8; content_length];
    timeout(IO_TIMEOUT, stream.read_exact(&mut body))
        .await
        .expect("timed out reading response body")
        .expect("failed to read response body");
    (head, body)
}

async fn read_to_end<S>(stream: &mut S) -> Vec<u8>
where
    S: AsyncRead + Unpin,
{
    let mut bytes = Vec::new();
    timeout(IO_TIMEOUT, stream.read_to_end(&mut bytes))
        .await
        .expect("timed out reading TLS response")
        .expect("failed to read TLS response");
    bytes
}

struct RunningServer {
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: Option<JoinHandle<std::io::Result<()>>>,
    slow_started: Arc<Notify>,
}

impl RunningServer {
    async fn start(config: ServerConfig, transport: TransportConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let slow_started = Arc::new(Notify::new());
        let service = Arc::new(TestService {
            slow_started: Arc::clone(&slow_started),
        });
        let (shutdown, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(serve_transport(
            listener,
            service,
            config,
            transport,
            shutdown_rx,
        ));
        Self {
            addr,
            shutdown,
            task: Some(task),
            slow_started,
        }
    }

    fn signal_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }

    async fn wait(mut self) {
        let task = self.task.take().expect("server task already consumed");
        let result = timeout(IO_TIMEOUT, task)
            .await
            .expect("server shutdown timed out")
            .expect("server task panicked");
        result.expect("server returned an io error");
    }

    async fn stop(self) {
        self.signal_shutdown();
        self.wait().await;
    }
}

fn temp_path(suffix: &str) -> PathBuf {
    std::env::temp_dir().join(format!("keldstone-m6-tls-{}-{suffix}", std::process::id()))
}

#[tokio::test]
async fn tls_http11_uses_scheme_keepalive_and_request_bodies() {
    let pki = test_pki();
    let server = RunningServer::start(ServerConfig::default(), tls_transport(&pki)).await;
    let mut tls = connect_tls(server.addr, client_config(&pki, true)).await;
    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(ALPN_H1));

    tls.write_all(b"GET /scheme HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    let (head, body) = read_response(&mut tls).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head:?}");
    assert_eq!(body, b"https");

    tls.write_all(b"POST /echo HTTP/1.1\r\nHost: test\r\nContent-Length: 5\r\n\r\nhello")
        .await
        .unwrap();
    let (_, body) = read_response(&mut tls).await;
    assert_eq!(body, b"hello");

    drop(tls);
    server.stop().await;
}

#[tokio::test]
async fn tls_supports_tls12_and_tls13() {
    let pki = test_pki();
    let server = RunningServer::start(ServerConfig::default(), tls_transport(&pki)).await;

    for (version, expected) in [
        (&rustls::version::TLS12, ProtocolVersion::TLSv1_2),
        (&rustls::version::TLS13, ProtocolVersion::TLSv1_3),
    ] {
        let client = client_config_with_versions(&pki, &[version], true);
        let mut tls = connect_tls(server.addr, client).await;
        assert_eq!(tls.get_ref().1.protocol_version(), Some(expected));
        tls.write_all(b"GET /one HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let (_, body) = read_response(&mut tls).await;
        assert_eq!(body, b"one");
        drop(tls);
    }

    server.stop().await;
}

#[tokio::test]
async fn tls_config_loads_pem_files_and_rejects_invalid_material() {
    let pki = test_pki();
    let cert_path = temp_path("cert.pem");
    let key_path = temp_path("key.pem");
    std::fs::write(&cert_path, &pki.cert_pem).unwrap();
    std::fs::write(&key_path, &pki.key_pem).unwrap();
    assert!(TlsConfig::from_pem_files(&cert_path, &key_path).is_ok());
    let _ = std::fs::remove_file(&cert_path);
    let _ = std::fs::remove_file(&key_path);

    assert!(TlsConfig::from_pem(b"not a certificate", b"not a key").is_err());
    assert!(TlsConfig::from_pem(b"", b"").is_err());
    assert!(
        TlsConfig::from_pem(pki.cert_pem.as_bytes(), b"not a key").is_err(),
        "invalid key material must fail"
    );
    let other = test_pki();
    assert!(
        TlsConfig::from_pem(pki.cert_pem.as_bytes(), other.key_pem.as_bytes()).is_err(),
        "mismatched certificate and key must fail"
    );

    let missing_cert = temp_path("missing-cert.pem");
    let missing_key = temp_path("missing-key.pem");
    let _ = std::fs::remove_file(&missing_cert);
    let _ = std::fs::remove_file(&missing_key);
    assert!(TlsConfig::from_pem_files(missing_cert, missing_key).is_err());
}

#[tokio::test]
async fn tls_handshake_timeout_and_untrusted_client_do_not_stop_server() {
    let pki = test_pki();
    let mut config = ServerConfig::default();
    config.limits.max_connections = 1;
    let transport = tls_transport(&pki).handshake_timeout(Duration::from_millis(80));
    let server = RunningServer::start(config, transport).await;

    let mut stalled = TcpStream::connect(server.addr).await.unwrap();
    let mut byte = [0u8; 1];
    let read = timeout(Duration::from_secs(1), stalled.read(&mut byte))
        .await
        .expect("stalled TLS handshake did not time out");
    assert!(
        matches!(read, Ok(0) | Err(_)),
        "stalled handshake should close the connection: {read:?}"
    );
    drop(stalled);

    let untrusted = client_config(&pki, false);
    let untrusted_result = timeout(IO_TIMEOUT, try_connect_tls(server.addr, untrusted)).await;
    assert!(
        untrusted_result.is_ok(),
        "untrusted TLS handshake timed out"
    );
    assert!(
        untrusted_result.unwrap().is_err(),
        "untrusted certificate must fail the TLS handshake"
    );

    let mut tls = connect_tls(server.addr, client_config(&pki, true)).await;
    tls.write_all(b"GET /one HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let (_, body) = read_response(&mut tls).await;
    assert_eq!(body, b"one");
    drop(tls);
    server.stop().await;
}

#[tokio::test]
async fn tls_limits_are_enforced() {
    let pki = test_pki();
    let mut config = ServerConfig::default();
    config.limits.max_body_bytes = 4;
    let server = RunningServer::start(config, tls_transport(&pki)).await;

    let mut tls = connect_tls(server.addr, client_config(&pki, true)).await;
    tls.write_all(
        b"POST /echo HTTP/1.1\r\nHost: test\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
    )
    .await
    .unwrap();
    let raw = read_to_end(&mut tls).await;
    let text = String::from_utf8(raw).unwrap();
    assert!(text.starts_with("HTTP/1.1 413 "), "{text:?}");
    drop(tls);
    server.stop().await;
}

#[tokio::test]
async fn tls_phase_timeouts_are_enforced() {
    let pki = test_pki();
    let mut config = ServerConfig::default();
    config.timeouts.header_read = Duration::from_millis(80);
    let server = RunningServer::start(config, tls_transport(&pki)).await;

    let mut tls = connect_tls(server.addr, client_config(&pki, true)).await;
    tls.write_all(b"GET /one HTTP/1.1\r\nHost: test\r\n")
        .await
        .unwrap();
    let raw = read_to_end(&mut tls).await;
    let text = String::from_utf8(raw).unwrap();
    assert!(text.starts_with("HTTP/1.1 408 "), "{text:?}");
    drop(tls);
    server.stop().await;
}

#[tokio::test]
async fn tls_streaming_response_uses_chunked_framing() {
    let pki = test_pki();
    let server = RunningServer::start(ServerConfig::default(), tls_transport(&pki)).await;

    let mut tls = connect_tls(server.addr, client_config(&pki, true)).await;
    tls.write_all(b"GET /stream HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let raw = read_to_end(&mut tls).await;
    let text = String::from_utf8(raw).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.contains("transfer-encoding: chunked"), "{head:?}");
    assert_eq!(body, "2\r\nab\r\n3\r\ncde\r\n0\r\n\r\n");
    drop(tls);
    server.stop().await;
}

#[tokio::test]
async fn tls_client_half_close_still_gets_and_ends_response() {
    let pki = test_pki();
    let server = RunningServer::start(ServerConfig::default(), tls_transport(&pki)).await;

    let mut tls = connect_tls(server.addr, client_config(&pki, true)).await;
    tls.write_all(b"GET /one HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    tls.shutdown().await.unwrap();
    let raw = read_to_end(&mut tls).await;
    let text = String::from_utf8(raw).unwrap();
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text:?}");
    assert!(text.ends_with("\r\n\r\none"), "{text:?}");
    drop(tls);
    server.stop().await;
}

#[tokio::test]
async fn tls_graceful_shutdown_finishes_in_flight_request() {
    let pki = test_pki();
    let server = RunningServer::start(ServerConfig::default(), tls_transport(&pki)).await;
    let mut tls = connect_tls(server.addr, client_config(&pki, true)).await;

    tls.write_all(b"GET /slow HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    timeout(IO_TIMEOUT, server.slow_started.notified())
        .await
        .expect("slow handler did not start");
    server.signal_shutdown();

    let (head, body) = read_response(&mut tls).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head:?}");
    assert_eq!(body, b"slow");
    drop(tls);
    server.wait().await;
}

#[tokio::test]
async fn tls_from_rustls_escape_hatch_serves_http11() {
    let pki = test_pki();
    let transport = TransportConfig::new().tls(TlsConfig::from_rustls(Arc::clone(
        &pki.rustls_server_config,
    )));
    let server = RunningServer::start(ServerConfig::default(), transport).await;

    let mut tls = connect_tls(server.addr, client_config(&pki, true)).await;
    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(ALPN_H1));
    tls.write_all(b"GET /one HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let (_, body) = read_response(&mut tls).await;
    assert_eq!(body, b"one");
    drop(tls);
    server.stop().await;
}
