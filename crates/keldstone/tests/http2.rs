#![cfg(feature = "http2")]

use std::time::Duration;

use bytes::Bytes;
use h2::client::SendRequest;
use http::StatusCode;
use keldstone::{
    App, Ctx, Http2Config, Input, RawCtx, Response, ServerConfig, TransportConfig, Version,
};
use tokio::net::TcpStream;
use tokio::time::timeout;

const IO_TIMEOUT: Duration = Duration::from_secs(2);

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

async fn stream_body(ctx: RawCtx<()>) -> Response {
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

async fn h2c_connect(
    addr: std::net::SocketAddr,
) -> (SendRequest<Bytes>, tokio::task::JoinHandle<()>) {
    let tcp = TcpStream::connect(addr).await.expect("connect h2c");
    let (sender, connection) = h2::client::handshake(tcp).await.expect("h2c handshake");
    let task = tokio::spawn(async move {
        let _ = connection.await;
    });
    (sender, task)
}

async fn get(
    sender: &mut SendRequest<Bytes>,
    scheme: &str,
    authority: &str,
    path: &str,
) -> (StatusCode, Vec<u8>) {
    let request = http::Request::builder()
        .method("GET")
        .uri(format!("{scheme}://{authority}{path}"))
        .body(())
        .expect("build h2 request");
    let (response, _send) = sender.send_request(request, true).expect("send h2 request");
    let response = timeout(IO_TIMEOUT, response)
        .await
        .expect("h2 response deadline")
        .expect("h2 response");
    let status = response.status();
    let mut recv = response.into_body();
    let mut body = Vec::new();
    while let Some(chunk) = recv.data().await {
        let chunk = chunk.expect("read h2 response body");
        let len = chunk.len();
        body.extend_from_slice(&chunk);
        let _ = recv.flow_control().release_capacity(len);
    }
    (status, body)
}

#[cfg(feature = "dev-errors")]
async fn get_accepting_html(
    sender: &mut SendRequest<Bytes>,
    scheme: &str,
    authority: &str,
    path: &str,
) -> (StatusCode, Vec<u8>) {
    let request = http::Request::builder()
        .method("GET")
        .uri(format!("{scheme}://{authority}{path}"))
        .header("accept", "text/html")
        .body(())
        .expect("build h2 request");
    let (response, _send) = sender.send_request(request, true).expect("send h2 request");
    let response = timeout(IO_TIMEOUT, response)
        .await
        .expect("h2 response deadline")
        .expect("h2 response");
    let status = response.status();
    let mut recv = response.into_body();
    let mut body = Vec::new();
    while let Some(chunk) = recv.data().await {
        let chunk = chunk.expect("read h2 response body");
        let len = chunk.len();
        body.extend_from_slice(&chunk);
        let _ = recv.flow_control().release_capacity(len);
    }
    (status, body)
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.get("/users/{id}")
        .input::<UserInput>()
        .handle(user)
        .unwrap();
    app.get("/scheme").handle_raw(scheme).unwrap();
    app.get("/version").handle_raw(version).unwrap();
    app.post("/stream-body")
        .stream_request_body()
        .handle_raw(stream_body)
        .unwrap();
    app
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_tls_003_framework_serves_typed_and_raw_routes_over_h2c() {
    let app = app();
    let (server, handle) = app
        .bind_transport(
            "127.0.0.1:0",
            ServerConfig::default(),
            TransportConfig::new().http2(Http2Config::new()),
        )
        .await
        .unwrap();
    let addr = handle.local_addr();
    let server_task = tokio::spawn(server.serve());
    let (mut sender, connection_task) = h2c_connect(addr).await;
    let authority = format!("localhost:{}", addr.port());

    let (status, body) = get(&mut sender, "http", &authority, "/users/42").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"42");
    let (status, body) = get(&mut sender, "http", &authority, "/scheme").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"http");
    let (status, body) = get(&mut sender, "http", &authority, "/version").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, Version::Http2.as_str().as_bytes());

    connection_task.abort();
    handle.shutdown();
    let result = timeout(IO_TIMEOUT, server_task)
        .await
        .expect("server shutdown timed out")
        .expect("server task panicked");
    result.expect("server returned an io error");
}

#[cfg(feature = "dev-errors")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_dev_error_page_uses_authority_when_host_is_absent() {
    let app = app().with_dev_error_page(keldstone::DevErrorPage::new());
    let (server, handle) = app
        .bind_transport(
            "127.0.0.1:0",
            ServerConfig::default(),
            TransportConfig::new().http2(Http2Config::new()),
        )
        .await
        .unwrap();
    let addr = handle.local_addr();
    let server_task = tokio::spawn(server.serve());
    let (mut sender, connection_task) = h2c_connect(addr).await;

    for authority in [
        format!("localhost:{}", addr.port()),
        format!("[::ffff:127.0.0.1]:{}", addr.port()),
    ] {
        let (status, body) = get_accepting_html(&mut sender, "http", &authority, "/missing").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let body = String::from_utf8(body).expect("utf-8 dev error page");
        assert!(
            body.contains("Keldstone development diagnostic"),
            "authority {authority} should render the loopback dev error page"
        );
    }

    let authority = format!("evil.test:{}", addr.port());
    let (status, body) = get_accepting_html(&mut sender, "http", &authority, "/missing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let body = String::from_utf8(body).expect("utf-8 problem details");
    assert!(
        !body.contains("Keldstone development diagnostic"),
        "non-loopback authority must keep the Problem Details response"
    );

    connection_task.abort();
    handle.shutdown();
    let result = timeout(IO_TIMEOUT, server_task)
        .await
        .expect("server shutdown timed out")
        .expect("server task panicked");
    result.expect("server returned an io error");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_streaming_request_body_reaches_the_handler() {
    let app = app();
    let (server, handle) = app
        .bind_transport(
            "127.0.0.1:0",
            ServerConfig::default().with_streaming_request_bodies(),
            TransportConfig::new().http2(Http2Config::new()),
        )
        .await
        .unwrap();
    let addr = handle.local_addr();
    let server_task = tokio::spawn(server.serve());
    let (mut sender, connection_task) = h2c_connect(addr).await;
    let authority = format!("localhost:{}", addr.port());

    let request = http::Request::builder()
        .method("POST")
        .uri(format!("http://{authority}/stream-body"))
        .body(())
        .expect("build h2 request");
    let (response, mut send) = sender
        .send_request(request, false)
        .expect("send h2 streaming request");
    send.send_data(Bytes::from_static(b"hello"), true)
        .expect("send h2 request body");
    let response = timeout(IO_TIMEOUT, response)
        .await
        .expect("h2 response deadline")
        .expect("h2 response");
    assert_eq!(response.status(), StatusCode::OK);
    let mut recv = response.into_body();
    let mut body = Vec::new();
    while let Some(chunk) = recv.data().await {
        let chunk = chunk.expect("read h2 response body");
        let len = chunk.len();
        body.extend_from_slice(&chunk);
        let _ = recv.flow_control().release_capacity(len);
    }
    assert_eq!(body, b"hello");

    connection_task.abort();
    handle.shutdown();
    let result = timeout(IO_TIMEOUT, server_task)
        .await
        .expect("server shutdown timed out")
        .expect("server task panicked");
    result.expect("server returned an io error");
}

#[cfg(feature = "tls")]
mod tls_tests {
    use super::*;
    use keldstone::TlsConfig;
    use rcgen::{CertifiedKey, generate_simple_self_signed};
    use rustls::pki_types::{CertificateDer, ServerName};
    use rustls::{ClientConfig, RootCertStore};
    use std::sync::Arc;
    use tokio_rustls::TlsConnector;

    fn test_pki() -> (CertificateDer<'static>, String, String) {
        let CertifiedKey { cert, signing_key } =
            generate_simple_self_signed(vec!["localhost".to_owned()])
                .expect("generate test certificate");
        (cert.der().clone(), cert.pem(), signing_key.serialize_pem())
    }

    fn client_config(cert_der: CertificateDer<'static>) -> Arc<ClientConfig> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut roots = RootCertStore::empty();
        roots.add(cert_der).expect("trust test certificate");
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("rustls client protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec()];
        Arc::new(config)
    }

    async fn h2_tls_connect(
        addr: std::net::SocketAddr,
        config: Arc<ClientConfig>,
    ) -> (SendRequest<Bytes>, tokio::task::JoinHandle<()>) {
        let tcp = TcpStream::connect(addr).await.expect("connect TLS");
        let connector = TlsConnector::from(config);
        let server_name = ServerName::try_from("localhost").expect("server name");
        let stream = timeout(IO_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .expect("TLS handshake timeout")
            .expect("TLS handshake");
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
    async fn h2_tls_003_framework_serves_typed_and_raw_routes_over_h2_tls() {
        let (cert_der, cert_pem, key_pem) = test_pki();
        let tls = TlsConfig::from_pem(cert_pem.as_bytes(), key_pem.as_bytes())
            .expect("load test certificate");
        let app = app();
        let (server, handle) = app
            .bind_transport(
                "127.0.0.1:0",
                ServerConfig::default(),
                TransportConfig::new().tls(tls).http2(Http2Config::new()),
            )
            .await
            .unwrap();
        let addr = handle.local_addr();
        let server_task = tokio::spawn(server.serve());
        let (mut sender, connection_task) = h2_tls_connect(addr, client_config(cert_der)).await;
        let authority = format!("localhost:{}", addr.port());

        let (status, body) = get(&mut sender, "https", &authority, "/users/7").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"7");
        let (status, body) = get(&mut sender, "https", &authority, "/scheme").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"https");
        let (status, body) = get(&mut sender, "https", &authority, "/version").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, Version::Http2.as_str().as_bytes());

        connection_task.abort();
        handle.shutdown();
        let result = timeout(IO_TIMEOUT, server_task)
            .await
            .expect("server shutdown timed out")
            .expect("server task panicked");
        result.expect("server returned an io error");
    }
}
