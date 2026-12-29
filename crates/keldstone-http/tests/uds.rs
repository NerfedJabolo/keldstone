#![cfg(all(feature = "uds", unix))]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use http::StatusCode;
use keldstone_http::{Request, Response, ServerConfig, Service, uds};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::time::timeout;

#[cfg(any(feature = "http2", feature = "tls"))]
use keldstone_http::TransportConfig;
#[cfg(any(feature = "http2", feature = "tls"))]
use tokio::task::JoinHandle;

static NEXT_PATH: AtomicU64 = AtomicU64::new(0);

struct TempSocket {
    path: PathBuf,
}

impl TempSocket {
    fn new(name: &str) -> Self {
        let id = NEXT_PATH.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "keldstone-http-uds-{}-{id}-{name}.sock",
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

struct TestService;

impl Service for TestService {
    async fn call<'a>(&'a self, request: Request<'a>) -> Response {
        let body = format!(
            "{} {} {}",
            request.method().as_str(),
            String::from_utf8_lossy(request.path()),
            request.scheme().as_str()
        );
        Response::full(StatusCode::OK, body.into_bytes())
    }
}

#[cfg(any(feature = "http2", feature = "tls"))]
async fn spawn_server(
    path: &Path,
    transport: TransportConfig,
) -> (watch::Sender<bool>, JoinHandle<std::io::Result<()>>) {
    let listener = uds::bind_with_permissions(path, 0o600).unwrap();
    let (shutdown, receiver) = watch::channel(false);
    let task = tokio::spawn(uds::serve_transport(
        listener,
        Arc::new(TestService),
        ServerConfig::default(),
        transport,
        receiver,
    ));
    (shutdown, task)
}

async fn get_http11(path: &Path, target: &str) -> String {
    let mut stream = UnixStream::connect(path).await.unwrap();
    stream
        .write_all(
            format!("GET {target} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
    let mut raw = Vec::new();
    timeout(Duration::from_secs(2), stream.read_to_end(&mut raw))
        .await
        .expect("Unix HTTP response timed out")
        .unwrap();
    String::from_utf8(raw).unwrap()
}

#[tokio::test]
async fn uds_serve_handles_plain_http11_and_leaves_path_cleanup_to_the_caller() {
    let socket = TempSocket::new("plain");
    let listener = uds::bind(socket.path()).unwrap();
    let (shutdown, receiver) = watch::channel(false);
    let task = tokio::spawn(uds::serve(
        listener,
        Arc::new(TestService),
        ServerConfig::default(),
        receiver,
    ));

    let response = get_http11(socket.path(), "/hello").await;
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "response was {response:?}"
    );
    assert!(
        response.ends_with("GET /hello http"),
        "response was {response:?}"
    );
    shutdown.send(true).unwrap();
    task.await.unwrap().unwrap();
    assert!(
        socket.path().exists(),
        "the low-level UDS listener must not unlink the caller-owned path"
    );
}

#[cfg(feature = "http2")]
#[tokio::test]
async fn uds_serve_handles_h2c_prior_knowledge() {
    use http::{Method, Request as HttpRequest};
    use keldstone_http::Http2Config;

    let socket = TempSocket::new("h2c");
    let (shutdown, task) = spawn_server(
        socket.path(),
        TransportConfig::new().http2(Http2Config::new()),
    )
    .await;

    let stream = UnixStream::connect(socket.path()).await.unwrap();
    let (mut sender, connection) = h2::client::handshake(stream).await.unwrap();
    let connection_task = tokio::spawn(async move {
        let _ = connection.await;
    });
    let request = HttpRequest::builder()
        .method(Method::GET)
        .uri("http://localhost/hello")
        .body(())
        .unwrap();
    let (response, _send) = sender.send_request(request, true).unwrap();
    let response = timeout(Duration::from_secs(2), response)
        .await
        .expect("h2c response timed out")
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = timeout(Duration::from_secs(2), async {
        let mut receive = response.into_body();
        let mut body = Vec::new();
        while let Some(chunk) = receive.data().await {
            let chunk = chunk.unwrap();
            body.extend_from_slice(&chunk);
            let _ = receive.flow_control().release_capacity(chunk.len());
        }
        body
    })
    .await
    .expect("h2c body timed out");
    assert_eq!(body, b"GET /hello http");

    shutdown.send(true).unwrap();
    task.await.unwrap().unwrap();
    connection_task.abort();
}

#[cfg(feature = "tls")]
#[tokio::test]
async fn uds_serve_handles_tls_http11() {
    use keldstone_http::TlsConfig;
    use rcgen::{CertifiedKey, generate_simple_self_signed};
    use rustls::RootCertStore;
    use rustls::pki_types::ServerName;
    use tokio_rustls::TlsConnector;

    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let cert_pem = cert.pem();
    let key_pem = signing_key.serialize_pem();
    let cert_der = cert.der().clone();
    let transport = TransportConfig::new()
        .tls(TlsConfig::from_pem(cert_pem.as_bytes(), key_pem.as_bytes()).unwrap());
    let socket = TempSocket::new("tls");
    let (shutdown, task) = spawn_server(socket.path(), transport).await;

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut roots = RootCertStore::empty();
    roots.add(cert_der).unwrap();
    let mut client_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    client_config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let connector = TlsConnector::from(Arc::new(client_config));

    let stream = UnixStream::connect(socket.path()).await.unwrap();
    let server_name = ServerName::try_from("localhost").unwrap();
    let mut tls = timeout(
        Duration::from_secs(2),
        connector.connect(server_name, stream),
    )
    .await
    .expect("TLS over UDS handshake timed out")
    .unwrap();
    tls.write_all(b"GET /hello HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut raw = Vec::new();
    timeout(Duration::from_secs(2), tls.read_to_end(&mut raw))
        .await
        .expect("TLS over UDS response timed out")
        .unwrap();
    let response = String::from_utf8(raw).unwrap();
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "response was {response:?}"
    );
    assert!(
        response.ends_with("GET /hello https"),
        "response was {response:?}"
    );

    shutdown.send(true).unwrap();
    task.await.unwrap().unwrap();
}
