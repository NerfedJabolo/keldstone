#![cfg(feature = "tls")]

use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustify::{App, Ctx, Input, RawCtx, Response, ServerConfig, TlsConfig, TransportConfig};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

const IO_TIMEOUT: Duration = Duration::from_secs(2);
const ALPN_H1: &[u8] = b"http/1.1";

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

fn test_pki() -> (CertificateDer<'static>, String, String) {
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()])
            .expect("generate test certificate");
    (cert.der().clone(), cert.pem(), signing_key.serialize_pem())
}

fn client_config(cert_der: CertificateDer<'static>) -> Arc<ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("rustls client protocol versions");
    let mut roots = RootCertStore::empty();
    roots.add(cert_der).expect("trust test certificate");
    let mut config = builder.with_root_certificates(roots).with_no_client_auth();
    config.alpn_protocols = vec![ALPN_H1.to_vec()];
    Arc::new(config)
}

async fn connect_tls(
    addr: std::net::SocketAddr,
    config: Arc<ClientConfig>,
) -> tokio_rustls::client::TlsStream<TcpStream> {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let connector = TlsConnector::from(config);
    let server_name = ServerName::try_from("localhost").unwrap();
    timeout(IO_TIMEOUT, connector.connect(server_name, tcp))
        .await
        .expect("TLS connect timed out")
        .expect("TLS connect failed")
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

#[tokio::test]
async fn bind_transport_serves_typed_and_raw_routes_over_tls() {
    let (cert_der, cert_pem, key_pem) = test_pki();
    let tls = TlsConfig::from_pem(cert_pem.as_bytes(), key_pem.as_bytes())
        .expect("load test certificate");
    let transport = TransportConfig::new().tls(tls);

    let mut app = App::new(());
    app.get("/users/{id}")
        .input::<UserInput>()
        .handle(user)
        .unwrap();
    app.get("/scheme").handle_raw(scheme).unwrap();

    let (server, handle) = app
        .bind_transport("127.0.0.1:0", ServerConfig::default(), transport)
        .await
        .unwrap();
    let addr = handle.local_addr();
    let server_task = tokio::spawn(server.serve());

    let mut tls = connect_tls(addr, client_config(cert_der)).await;
    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(ALPN_H1));

    tls.write_all(b"GET /users/42 HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    let (head, body) = read_response(&mut tls).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head:?}");
    assert_eq!(body, b"42");

    tls.write_all(b"GET /scheme HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    let (_, body) = read_response(&mut tls).await;
    assert_eq!(body, b"https");

    drop(tls);
    handle.shutdown();
    let result = timeout(IO_TIMEOUT, server_task)
        .await
        .expect("server shutdown timed out")
        .expect("server task panicked");
    result.expect("server returned an io error");
}

#[cfg(feature = "websocket")]
mod websocket_tls_tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use rustify::websocket::{WebSocketError, accept};
    use rustify::{Message, WebSocket};
    use tokio_tungstenite::client_async;

    async fn websocket_echo(ctx: RawCtx<()>) -> Result<Response, WebSocketError> {
        accept(&ctx.request, |mut socket: WebSocket| async move {
            while let Some(Ok(message)) = socket.next().await {
                if let Message::Text(text) = message {
                    let reply = format!("echo:{text}");
                    if socket.send(Message::Text(reply.into())).await.is_err() {
                        break;
                    }
                }
            }
        })
    }

    #[tokio::test]
    async fn websocket_upgrade_works_over_tls() {
        let (cert_der, cert_pem, key_pem) = test_pki();
        let tls = TlsConfig::from_pem(cert_pem.as_bytes(), key_pem.as_bytes())
            .expect("load test certificate");
        let transport = TransportConfig::new().tls(tls);

        let mut app = App::new(());
        app.get("/ws").handle_raw(websocket_echo).unwrap();
        let (server, handle) = app
            .bind_transport("127.0.0.1:0", ServerConfig::default(), transport)
            .await
            .unwrap();
        let addr = handle.local_addr();
        let server_task = tokio::spawn(server.serve());

        let tls = connect_tls(addr, client_config(cert_der)).await;
        let (mut client, _) = client_async("ws://localhost/ws", tls)
            .await
            .expect("TLS websocket handshake failed");
        client
            .send(Message::Text("tls".into()))
            .await
            .expect("TLS websocket send failed");
        let message = timeout(IO_TIMEOUT, client.next())
            .await
            .expect("TLS websocket response timed out")
            .expect("TLS websocket stream ended")
            .expect("TLS websocket receive failed");
        assert_eq!(message, Message::Text("echo:tls".into()));
        let _ = client.close(None).await;
        handle.shutdown();
        let result = timeout(IO_TIMEOUT, server_task)
            .await
            .expect("server shutdown timed out")
            .expect("server task panicked");
        result.expect("server returned an io error");
    }
}
