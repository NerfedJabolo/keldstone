//! M6.0 spike: prove that rustls and h2 can serve through the existing
//! semantic `Service` seam.
//!
//! This module is compiled only for tests with both `tls` and `http2`
//! enabled. It is not a public transport API and is expected to be replaced
//! by the M6.1/M6.2 transport implementation.

use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h2::RecvStream;
use h2::server::{self, SendResponse};
use http::header::{self, CONTENT_TYPE};
use http::{HeaderValue, Method, Request as HttpRequest, Response as HttpResponse, StatusCode};
use rcgen::generate_simple_self_signed;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore, ServerConfig as RustlsServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::ServerConfig;
use crate::conn::serve_connection;
use crate::headers::{HeaderSpan, Span};
use crate::request::{Request, RequestHead, Scheme, TargetKind, Version};
use crate::response::{Response, ResponseBody};
use crate::service::Service;

const SPIKE_BODY: &[u8] = b"spike-ok";

type SpikeResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

struct SpikeService {
    expected_version: Version,
}

impl Service for SpikeService {
    async fn call<'a>(&'a self, request: Request<'a>) -> Response {
        let valid = request.method() == Method::GET
            && request.path() == b"/static"
            && request.scheme() == Scheme::Https
            && request.version() == self.expected_version
            && request.authority() == Some(b"localhost".as_slice())
            && request.headers().get("x-spike") == Some(b"yes".as_slice());

        if valid {
            Response::full(StatusCode::OK, SPIKE_BODY)
                .with_header(CONTENT_TYPE, HeaderValue::from_static("text/plain"))
        } else {
            Response::full(StatusCode::BAD_REQUEST, b"invalid spike request".as_slice())
        }
    }
}

fn tls_configs(alpn: &[&[u8]]) -> (Arc<RustlsServerConfig>, Arc<ClientConfig>) {
    let rcgen::CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()])
            .expect("generate test certificate");
    let cert_der = cert.der().clone();
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(signing_key.serialize_der()));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());

    let mut server = RustlsServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .expect("rustls server protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .expect("rustls test server certificate");
    server.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();

    let mut roots = RootCertStore::empty();
    roots
        .add(cert_der)
        .expect("trust the test server certificate");
    let mut client = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("rustls client protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    client.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();

    (Arc::new(server), Arc::new(client))
}

async fn serve_h1_tls(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    service: Arc<SpikeService>,
) -> SpikeResult<()> {
    let (tcp, peer_addr) = listener.accept().await?;
    tcp.set_nodelay(true)?;
    let tls = acceptor.accept(tcp).await?;
    if tls.get_ref().1.alpn_protocol() != Some(b"http/1.1".as_slice()) {
        return Err("server ALPN did not select http/1.1".into());
    }

    let (_shutdown, shutdown_rx) = watch::channel(false);
    serve_connection(
        tls,
        service,
        Arc::new(ServerConfig::default()),
        shutdown_rx,
        Some(peer_addr),
        Scheme::Https,
    )
    .await?;
    Ok(())
}

async fn serve_h2_tls(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    service: Arc<SpikeService>,
) -> SpikeResult<()> {
    let (tcp, peer_addr) = listener.accept().await?;
    tcp.set_nodelay(true)?;
    let tls = acceptor.accept(tcp).await?;
    if tls.get_ref().1.alpn_protocol() != Some(b"h2".as_slice()) {
        return Err("server ALPN did not select h2".into());
    }

    let mut connection = server::handshake(tls).await?;
    let mut tasks = JoinSet::new();
    while let Some(result) = connection.accept().await {
        let (request, respond) = match result {
            Ok(accepted) => accepted,
            Err(_) => break,
        };
        let service = Arc::clone(&service);
        tasks.spawn(async move { handle_h2_request(request, respond, service, peer_addr).await });
    }

    while let Some(joined) = tasks.join_next().await {
        joined.map_err(|error| -> Box<dyn Error + Send + Sync> { Box::new(error) })??;
    }
    Ok(())
}

async fn handle_h2_request(
    request: HttpRequest<RecvStream>,
    mut respond: SendResponse<Bytes>,
    service: Arc<SpikeService>,
    peer_addr: SocketAddr,
) -> SpikeResult<()> {
    let (parts, mut body_stream) = request.into_parts();
    let method = parts.method;
    let uri = parts.uri;
    let headers = parts.headers;

    let mut body = Vec::new();
    while let Some(data) = body_stream.data().await {
        let data = data?;
        let len = data.len();
        body.extend_from_slice(&data);
        let _ = body_stream.flow_control().release_capacity(len);
    }

    let scheme = match uri.scheme_str() {
        Some("https") => Scheme::Https,
        Some("http") => Scheme::Http,
        _ => return Err("HTTP/2 request has no supported :scheme".into()),
    };
    let target = uri
        .path_and_query()
        .map(|path| path.as_str().as_bytes().to_vec())
        .ok_or("HTTP/2 request has no :path")?;
    let (path_end, query_start) = match target.iter().position(|&byte| byte == b'?') {
        Some(index) => (index, Some(index + 1)),
        None => (target.len(), None),
    };
    let path = &target[..path_end];
    if !path.starts_with(b"/") {
        return Err("HTTP/2 request target is not origin-form".into());
    }
    let query = query_start.map(|start| &target[start..]);
    let authority = uri.authority().map(|value| value.as_str().as_bytes());

    let mut header_buffer = Vec::new();
    let mut spans = Vec::new();
    for (name, value) in headers.iter() {
        let name_start = header_buffer.len();
        header_buffer.extend_from_slice(name.as_str().as_bytes());
        let name_end = header_buffer.len();
        let value_start = header_buffer.len();
        header_buffer.extend_from_slice(value.as_bytes());
        let value_end = header_buffer.len();
        spans.push(HeaderSpan {
            name: Span::new(name_start, name_end),
            value: Span::new(value_start, value_end),
        });
    }

    let head = RequestHead::new(
        &method,
        Version::Http2,
        scheme,
        TargetKind::Origin,
        &header_buffer,
        &spans,
        &target,
        path,
        query,
        authority,
    );
    let request = Request::new(head, &body, Some(peer_addr));
    let response = service.call(request).await;
    send_h2_response(response, &mut respond)
}

fn send_h2_response(response: Response, respond: &mut SendResponse<Bytes>) -> SpikeResult<()> {
    let status = response.status();
    let headers = response.headers().clone();
    let body = match response.body() {
        ResponseBody::Empty => None,
        ResponseBody::Full(body) => Some(body.clone()),
        ResponseBody::Stream(_) => {
            return Err("streaming responses are not implemented in the M6.0 spike".into());
        }
    };

    let mut http_response = HttpResponse::new(());
    *http_response.status_mut() = status;
    let out_headers = http_response.headers_mut();
    for (name, value) in headers.iter() {
        if matches!(
            name.as_str(),
            "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "upgrade"
        ) || name.as_str() == "te"
            || name.as_str() == "content-length"
        {
            continue;
        }
        out_headers.append(name.clone(), value.clone());
    }
    if let Some(body) = &body {
        out_headers.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_str(&body.len().to_string())?,
        );
    }

    let end_of_stream = body.is_none();
    let mut send = respond.send_response(http_response, end_of_stream)?;
    if let Some(body) = body {
        send.send_data(body, true)?;
    }
    Ok(())
}

async fn connect_tls(
    addr: SocketAddr,
    client: Arc<ClientConfig>,
) -> SpikeResult<tokio_rustls::client::TlsStream<TcpStream>> {
    let tcp = TcpStream::connect(addr).await?;
    let connector = TlsConnector::from(client);
    let server_name = ServerName::try_from("localhost")?;
    Ok(connector.connect(server_name, tcp).await?)
}

#[test]
fn http2_version_spelling() {
    assert_eq!(Version::Http2.as_str(), "HTTP/2");
}

#[tokio::test]
async fn spike_http1_over_tls() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_config, client_config) = tls_configs(&[b"http/1.1"]);
    let acceptor = TlsAcceptor::from(server_config);
    let service = Arc::new(SpikeService {
        expected_version: Version::Http11,
    });
    let server = tokio::spawn(serve_h1_tls(listener, acceptor, service));

    let client = async {
        let mut tls = connect_tls(addr, client_config).await.unwrap();
        assert_eq!(
            tls.get_ref().1.alpn_protocol(),
            Some(b"http/1.1".as_slice())
        );
        tls.write_all(
            b"GET /static HTTP/1.1\r\n\
              Host: localhost\r\n\
              x-spike: yes\r\n\
              Connection: close\r\n\
              \r\n",
        )
        .await
        .unwrap();
        let mut response = Vec::new();
        tls.read_to_end(&mut response).await.unwrap();
        drop(tls);
        String::from_utf8(response).unwrap()
    };

    let response = tokio::time::timeout(Duration::from_secs(3), client)
        .await
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response:?}");
    assert!(response.ends_with("\r\n\r\nspike-ok"), "{response:?}");

    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn spike_http2_over_tls() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_config, client_config) = tls_configs(&[b"h2", b"http/1.1"]);
    let acceptor = TlsAcceptor::from(server_config);
    let service = Arc::new(SpikeService {
        expected_version: Version::Http2,
    });
    let server = tokio::spawn(serve_h2_tls(listener, acceptor, service));

    let client = async {
        let tls = connect_tls(addr, client_config).await.unwrap();
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(b"h2".as_slice()));
        let (mut client, connection) = h2::client::handshake(tls).await.unwrap();
        let driver = tokio::spawn(connection);

        let request = HttpRequest::builder()
            .method(Method::GET)
            .uri("https://localhost/static")
            .header("x-spike", "yes")
            .body(())
            .unwrap();
        let (response, send_stream) = client.send_request(request, true).unwrap();
        drop(send_stream);
        let response = response.await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/plain")
        );

        let mut body_stream = response.into_body();
        let mut body = Vec::new();
        while let Some(data) = body_stream.data().await {
            let data = data.unwrap();
            let len = data.len();
            body.extend_from_slice(&data);
            let _ = body_stream.flow_control().release_capacity(len);
        }
        assert_eq!(body, SPIKE_BODY);

        drop(client);
        driver.abort();
        let _ = driver.await;
    };

    tokio::time::timeout(Duration::from_secs(3), client)
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
