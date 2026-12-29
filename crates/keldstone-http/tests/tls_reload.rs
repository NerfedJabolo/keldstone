#![cfg(feature = "tls")]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

#[cfg(feature = "http3")]
use http::Method;
use http::StatusCode;
use keldstone_http::{
    CertificateReloader, Request, Response, ServerConfig, Service, TlsConfig, TransportConfig,
    serve_transport,
};
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

#[cfg(feature = "http3")]
use bytes::Buf;
#[cfg(feature = "http3")]
use h3_quinn::quinn;
#[cfg(feature = "http3")]
use keldstone_http::Http3Config;
#[cfg(feature = "http3")]
use std::future::poll_fn;

const IO_TIMEOUT: Duration = Duration::from_secs(3);

struct TestCert {
    der: CertificateDer<'static>,
    cert_pem: String,
    key_pem: String,
}

impl TestCert {
    fn new(name: &str) -> Self {
        let CertifiedKey { cert, signing_key } =
            generate_simple_self_signed(vec![name.to_owned()]).expect("generate test certificate");
        Self {
            der: cert.der().clone(),
            cert_pem: cert.pem(),
            key_pem: signing_key.serialize_pem(),
        }
    }
}

struct Hello;

impl Service for Hello {
    async fn call<'a>(&'a self, _request: Request<'a>) -> Response {
        Response::new(StatusCode::OK, b"hello".as_slice())
    }
}

struct RunningServer {
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<std::io::Result<()>>,
}

impl RunningServer {
    async fn start(transport: TransportConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(serve_transport(
            listener,
            Arc::new(Hello),
            ServerConfig::default(),
            transport,
            shutdown_rx,
        ));
        Self {
            addr,
            shutdown,
            task,
        }
    }

    async fn stop(self) {
        let _ = self.shutdown.send(true);
        timeout(IO_TIMEOUT, self.task)
            .await
            .expect("server shutdown timed out")
            .expect("server task panicked")
            .expect("server returned an io error");
    }
}

async fn try_connect(
    addr: SocketAddr,
    name: &str,
    cert: &TestCert,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, Box<dyn std::error::Error + Send + Sync>> {
    let mut roots = RootCertStore::empty();
    roots.add(cert.der.clone())?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let tcp = TcpStream::connect(addr).await?;
    let connector = TlsConnector::from(Arc::new(config));
    let server_name = ServerName::try_from(name.to_owned())?;
    Ok(connector.connect(server_name, tcp).await?)
}

async fn connect(addr: SocketAddr, name: &str, cert: &TestCert) {
    timeout(IO_TIMEOUT, try_connect(addr, name, cert))
        .await
        .expect("TLS connect timed out")
        .expect("TLS connect failed");
}

async fn connect_rejects(addr: SocketAddr, name: &str, cert: &TestCert) {
    let result = timeout(IO_TIMEOUT, try_connect(addr, name, cert)).await;
    assert!(
        !matches!(result, Ok(Ok(_))),
        "TLS handshake unexpectedly trusted {name} with the wrong certificate"
    );
}

#[tokio::test]
async fn sni_resolution_prefers_exact_then_longest_wildcard_then_default() {
    let default = TestCert::new("default.test");
    let exact = TestCert::new("api.example.test");
    let wildcard = TestCert::new("*.wild.test");
    let exact_wild = TestCert::new("exact.wild.test");
    let reloader = CertificateReloader::new()
        .with_default_pem(default.cert_pem.as_bytes(), default.key_pem.as_bytes())
        .unwrap()
        .with_sni_pem(
            "api.example.test",
            exact.cert_pem.as_bytes(),
            exact.key_pem.as_bytes(),
        )
        .unwrap()
        .with_sni_pem(
            "*.wild.test",
            wildcard.cert_pem.as_bytes(),
            wildcard.key_pem.as_bytes(),
        )
        .unwrap()
        .with_sni_pem(
            "exact.wild.test",
            exact_wild.cert_pem.as_bytes(),
            exact_wild.key_pem.as_bytes(),
        )
        .unwrap();
    let server = RunningServer::start(
        TransportConfig::new().tls(TlsConfig::from_reloader(reloader).unwrap()),
    )
    .await;

    connect(server.addr, "default.test", &default).await;
    connect(server.addr, "api.example.test", &exact).await;
    connect(server.addr, "one.wild.test", &wildcard).await;
    connect(server.addr, "exact.wild.test", &exact_wild).await;
    connect_rejects(server.addr, "exact.wild.test", &wildcard).await;
    connect_rejects(server.addr, "api.example.test", &default).await;
    server.stop().await;
}

#[tokio::test]
async fn reload_swaps_complete_certificates_and_keeps_the_previous_one_on_error() {
    let default_old = TestCert::new("default.test");
    let default_new = TestCert::new("default.test");
    let sni_old = TestCert::new("api.example.test");
    let sni_new = TestCert::new("api.example.test");
    let reloader = CertificateReloader::new()
        .with_default_pem(
            default_old.cert_pem.as_bytes(),
            default_old.key_pem.as_bytes(),
        )
        .unwrap()
        .with_sni_pem(
            "api.example.test",
            sni_old.cert_pem.as_bytes(),
            sni_old.key_pem.as_bytes(),
        )
        .unwrap();
    let server = RunningServer::start(
        TransportConfig::new().tls(TlsConfig::from_reloader(reloader.clone()).unwrap()),
    )
    .await;

    connect(server.addr, "default.test", &default_old).await;
    connect(server.addr, "api.example.test", &sni_old).await;

    reloader
        .reload_default_pem(
            default_new.cert_pem.as_bytes(),
            default_new.key_pem.as_bytes(),
        )
        .unwrap();
    connect(server.addr, "default.test", &default_new).await;
    connect_rejects(server.addr, "default.test", &default_old).await;

    assert!(
        reloader
            .reload_default_pem(b"not a certificate", b"not a key")
            .is_err()
    );
    connect(server.addr, "default.test", &default_new).await;

    reloader
        .reload_sni_pem(
            "api.example.test",
            sni_new.cert_pem.as_bytes(),
            sni_new.key_pem.as_bytes(),
        )
        .unwrap();
    connect(server.addr, "api.example.test", &sni_new).await;
    connect_rejects(server.addr, "api.example.test", &sni_old).await;
    server.stop().await;
}

#[cfg(feature = "http3")]
async fn h3_status(
    addr: SocketAddr,
    name: &str,
    cert: &TestCert,
) -> Result<StatusCode, Box<dyn std::error::Error + Send + Sync>> {
    let mut roots = RootCertStore::empty();
    roots.add(cert.der.clone())?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let client_config = quinn::ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(tls)?,
    ));
    let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse()?)?;
    endpoint.set_default_client_config(client_config);
    let connection = timeout(IO_TIMEOUT, endpoint.connect(addr, name)?).await??;
    let (mut driver, mut send) = h3::client::new(h3_quinn::Connection::new(connection)).await?;
    let driver = tokio::spawn(async move {
        let _ = poll_fn(|cx| driver.poll_close(cx)).await;
    });
    let request = http::Request::builder()
        .method(Method::GET)
        .uri(format!("https://{name}:{}/", addr.port()))
        .body(())?;
    let mut stream = timeout(IO_TIMEOUT, send.send_request(request)).await??;
    timeout(IO_TIMEOUT, stream.finish()).await??;
    let response = timeout(IO_TIMEOUT, stream.recv_response()).await??;
    let status = response.status();
    let mut received = Vec::new();
    loop {
        let chunk = timeout(IO_TIMEOUT, stream.recv_data()).await??;
        let Some(mut chunk) = chunk else {
            break;
        };
        let length = chunk.remaining();
        received.extend_from_slice(&chunk.copy_to_bytes(length));
    }
    assert_eq!(received, b"hello");
    endpoint.close(0u32.into(), b"test done");
    driver.abort();
    Ok(status)
}

#[cfg(feature = "http3")]
#[tokio::test]
async fn http3_new_connections_use_reloaded_certificates() {
    let old = TestCert::new("default.test");
    let new = TestCert::new("default.test");
    let reloader = CertificateReloader::new()
        .with_default_pem(old.cert_pem.as_bytes(), old.key_pem.as_bytes())
        .unwrap();
    let transport = TransportConfig::new()
        .tls(TlsConfig::from_reloader(reloader.clone()).unwrap())
        .http3(Http3Config::new())
        .unwrap();
    let server = RunningServer::start(transport).await;

    assert_eq!(
        timeout(IO_TIMEOUT, h3_status(server.addr, "default.test", &old))
            .await
            .unwrap()
            .unwrap(),
        StatusCode::OK
    );
    reloader
        .reload_default_pem(new.cert_pem.as_bytes(), new.key_pem.as_bytes())
        .unwrap();
    assert_eq!(
        timeout(IO_TIMEOUT, h3_status(server.addr, "default.test", &new))
            .await
            .unwrap()
            .unwrap(),
        StatusCode::OK
    );
    assert!(
        timeout(IO_TIMEOUT, h3_status(server.addr, "default.test", &old))
            .await
            .unwrap()
            .is_err()
    );
    server.stop().await;
}
