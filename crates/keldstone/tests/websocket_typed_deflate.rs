#![cfg(feature = "websocket-deflate")]

use std::time::Duration;

use http::header::{HeaderMap, HeaderName, HeaderValue};
use keldstone::{
    App, CloseCode, JsonSchema, WebSocketMessageError, WebSocketOptions, WebSocketSession,
    WebSocketSessionError,
};
#[cfg(feature = "websocket-binary")]
use keldstone::{JsonWebSocketCodec, MessagePackCodec, WebSocketCodecSession};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use ws_pmd::{ClientConfig, ClientOffer, DecompressedLimit, EncoderConfig, PmdComposition};

use support::TestServer;

mod support;

const READ_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
struct ClientMessage {
    text: String,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
struct ServerMessage {
    text: String,
}

async fn echo(mut session: WebSocketSession<(), (), ClientMessage, ServerMessage>) {
    while let Ok(Some(message)) = session.recv().await {
        if session
            .send(ServerMessage { text: message.text })
            .await
            .is_err()
        {
            break;
        }
    }
}

fn echo_app(deflate: bool) -> App<()> {
    let mut app = App::new(());
    let route = app
        .websocket("/ws")
        .messages::<ClientMessage, ServerMessage>();
    let route = if deflate {
        route.permessage_deflate(true)
    } else {
        route
    };
    route.handle(echo).unwrap();
    app
}

fn echo_app_with_options(options: WebSocketOptions) -> App<()> {
    let mut app = App::new(());
    app.websocket("/ws")
        .messages::<ClientMessage, ServerMessage>()
        .options(options)
        .handle(echo)
        .unwrap();
    app
}

async fn close_on_bye(mut session: WebSocketSession<(), (), ClientMessage, ServerMessage>) {
    if let Ok(Some(message)) = session.recv().await {
        if message.text == "bye" {
            let _ = session.close(CloseCode::Away, "bye").await;
        } else {
            let _ = session.send(ServerMessage { text: message.text }).await;
        }
    }
}

#[derive(Clone)]
struct Probe {
    errors: tokio::sync::mpsc::UnboundedSender<WebSocketMessageError>,
}

async fn probe_handler(mut session: WebSocketSession<(), Probe, ClientMessage, ServerMessage>) {
    let errors = session.state().errors.clone();
    loop {
        match session.recv().await {
            Ok(Some(message)) => {
                if session
                    .send(ServerMessage { text: message.text })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                let _ = errors.send(error);
                break;
            }
        }
    }
}

fn probe_app(
    deflate: bool,
    max_message_size: Option<usize>,
    max_frame_size: Option<usize>,
    idle_timeout: Option<Duration>,
) -> (
    App<Probe>,
    tokio::sync::mpsc::UnboundedReceiver<WebSocketMessageError>,
) {
    let (errors, receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut options = WebSocketOptions::new();
    if deflate {
        options = options.permessage_deflate(true);
    }
    if let Some(max) = max_message_size {
        options = options.max_message_size(max);
    }
    if let Some(max) = max_frame_size {
        options = options.max_frame_size(max);
    }
    if let Some(timeout) = idle_timeout {
        options = options.idle_timeout(timeout);
    }
    let mut app = App::new(Probe { errors });
    app.websocket("/ws")
        .messages::<ClientMessage, ServerMessage>()
        .options(options)
        .handle(probe_handler)
        .unwrap();
    (app, receiver)
}

async fn read_head(stream: &mut TcpStream) -> String {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 512];
    loop {
        let read = tokio::time::timeout(READ_TIMEOUT, stream.read(&mut chunk))
            .await
            .expect("handshake timed out")
            .unwrap();
        assert!(read > 0, "connection closed during handshake");
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
            return head;
        }
    }
}

fn parse_headers(head: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for line in head.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            let name = HeaderName::from_bytes(name.trim().as_bytes()).unwrap();
            let value = HeaderValue::from_str(value.trim()).unwrap();
            headers.append(name, value);
        }
    }
    headers
}

async fn read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut first = [0_u8; 2];
    tokio::time::timeout(READ_TIMEOUT, stream.read_exact(&mut first))
        .await
        .expect("frame header timed out")
        .unwrap();
    let mut length = u64::from(first[1] & 0x7f);
    if length == 126 {
        let mut extended = [0_u8; 2];
        tokio::time::timeout(READ_TIMEOUT, stream.read_exact(&mut extended))
            .await
            .expect("extended length timed out")
            .unwrap();
        length = u64::from(u16::from_be_bytes(extended));
    } else if length == 127 {
        let mut extended = [0_u8; 8];
        tokio::time::timeout(READ_TIMEOUT, stream.read_exact(&mut extended))
            .await
            .expect("extended length timed out")
            .unwrap();
        length = u64::from_be_bytes(extended);
    }
    let masked = first[1] & 0x80 != 0;
    let mask = if masked {
        let mut mask = [0_u8; 4];
        tokio::time::timeout(READ_TIMEOUT, stream.read_exact(&mut mask))
            .await
            .expect("mask timed out")
            .unwrap();
        Some(mask)
    } else {
        None
    };
    let mut payload = vec![0_u8; usize::try_from(length).unwrap()];
    tokio::time::timeout(READ_TIMEOUT, stream.read_exact(&mut payload))
        .await
        .expect("payload timed out")
        .unwrap();
    if let Some(mask) = mask {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    (first[0], payload)
}

async fn send_frame(stream: &mut TcpStream, first: u8, payload: &[u8]) {
    let mut frame = vec![first];
    if payload.len() < 126 {
        frame.push(0x80 | payload.len() as u8);
    } else if payload.len() <= usize::from(u16::MAX) {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    let mask = [0x12, 0x34, 0x56, 0x78];
    frame.extend_from_slice(&mask);
    for (index, byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask[index % 4]);
    }
    stream.write_all(&frame).await.unwrap();
    stream.flush().await.unwrap();
}

async fn open_handshake(
    server: &TestServer,
    path: &str,
    extension: Option<&str>,
) -> (TcpStream, String) {
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    let mut request = String::from("GET ");
    request.push_str(path);
    request.push_str(
        " HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n",
    );
    if let Some(extension) = extension {
        request.push_str("Sec-WebSocket-Extensions: ");
        request.push_str(extension);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let head = read_head(&mut stream).await;
    (stream, head)
}

struct Client {
    stream: TcpStream,
    codecs: Option<(ws_pmd::Encoder, ws_pmd::Decoder)>,
    response_headers: HeaderMap,
}

impl Client {
    async fn connect(server: &TestServer, path: &str, offer_deflate: bool) -> Self {
        let mut request_headers = HeaderMap::new();
        let handshake = offer_deflate.then(|| {
            let offer = ClientOffer::install(
                ClientConfig::new()
                    .server_no_context_takeover(true)
                    .client_no_context_takeover(true),
                &mut request_headers,
            )
            .unwrap();
            offer.seal(&request_headers).unwrap()
        });
        let extension = request_headers
            .get_all("sec-websocket-extensions")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect::<Vec<_>>()
            .join(", ");
        let (stream, head) = open_handshake(
            server,
            path,
            (!extension.is_empty()).then_some(extension.as_str()),
        )
        .await;
        assert!(
            head.starts_with("HTTP/1.1 101"),
            "handshake response: {head}"
        );
        let response_headers = parse_headers(&head);
        let codecs = handshake.and_then(|handshake| {
            handshake
                .finish(&response_headers, PmdComposition::Compatible)
                .unwrap()
                .map(|negotiated| negotiated.into_codecs(EncoderConfig::new()))
        });
        Self {
            stream,
            codecs,
            response_headers,
        }
    }

    fn negotiated(&self) -> bool {
        self.codecs.is_some()
    }

    fn extension_header(&self) -> Option<&str> {
        self.response_headers
            .get("sec-websocket-extensions")
            .and_then(|value| value.to_str().ok())
    }

    async fn send_text(&mut self, text: &str) {
        if let Some((encoder, _)) = self.codecs.as_mut() {
            let payload = encoder.prepare_message(text.as_bytes()).unwrap().commit();
            send_frame(&mut self.stream, 0xC1, &payload).await;
        } else {
            send_frame(&mut self.stream, 0x81, text.as_bytes()).await;
        }
    }

    async fn send_binary(&mut self, data: &[u8]) {
        if let Some((encoder, _)) = self.codecs.as_mut() {
            let payload = encoder.prepare_message(data).unwrap().commit();
            send_frame(&mut self.stream, 0xC2, &payload).await;
        } else {
            send_frame(&mut self.stream, 0x82, data).await;
        }
    }

    async fn send_uncompressed_text(&mut self, text: &str) {
        send_frame(&mut self.stream, 0x81, text.as_bytes()).await;
    }

    async fn send_compressed_text_frame(&mut self, payload: &[u8]) {
        send_frame(&mut self.stream, 0xC1, payload).await;
    }

    async fn send_close(&mut self, code: u16) {
        send_frame(&mut self.stream, 0x88, &code.to_be_bytes()).await;
    }

    async fn read_raw_frame(&mut self) -> (u8, Vec<u8>) {
        read_frame(&mut self.stream).await
    }

    async fn read_data_message(&mut self) -> Option<(u8, Vec<u8>, bool)> {
        loop {
            let (first, mut payload) = read_frame(&mut self.stream).await;
            let opcode = first & 0x0f;
            match opcode {
                0x9 => {
                    send_frame(&mut self.stream, 0x8A, &payload).await;
                }
                0xA => {}
                0x8 => return None,
                _ => {
                    let compressed = first & 0x40 != 0;
                    if compressed {
                        let (_, decoder) = self
                            .codecs
                            .as_mut()
                            .expect("server compressed without negotiating an extension");
                        payload = decoder
                            .decompress(&payload, true, DecompressedLimit::bytes(1024 * 1024))
                            .expect("decode server message");
                    }
                    return Some((opcode, payload, compressed));
                }
            }
        }
    }
}

async fn expect_error(
    receiver: &mut tokio::sync::mpsc::UnboundedReceiver<WebSocketMessageError>,
) -> WebSocketMessageError {
    tokio::time::timeout(READ_TIMEOUT, receiver.recv())
        .await
        .expect("timed out waiting for a typed WebSocket error")
        .expect("typed WebSocket error channel closed")
}

#[tokio::test]
async fn typed_json_route_negotiates_deflate_and_round_trips_compressed_messages() {
    let server = TestServer::start(echo_app(true)).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated(), "deflate was not negotiated");
    assert!(
        client
            .extension_header()
            .is_some_and(|value| value.contains("permessage-deflate")),
        "missing extension response: {:?}",
        client.extension_header()
    );

    client.send_text(r#"{"text":"hello"}"#).await;
    let (opcode, payload, compressed) = client.read_data_message().await.expect("echoed message");
    assert_eq!(opcode, 0x1);
    assert!(compressed, "server echo should be compressed");
    let message: ServerMessage = serde_json::from_slice(&payload).expect("decode echo");
    assert_eq!(message.text, "hello");

    client.send_text(r#"{"text":"second"}"#).await;
    let (_, payload, compressed) = client
        .read_data_message()
        .await
        .expect("second echoed message");
    assert!(compressed, "second server echo should be compressed");
    let message: ServerMessage = serde_json::from_slice(&payload).expect("decode echo");
    assert_eq!(message.text, "second");

    client.send_close(1000).await;
    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn typed_json_route_falls_back_when_client_does_not_offer_deflate() {
    let server = TestServer::start(echo_app(true)).await;
    let mut client = Client::connect(&server, "/ws", false).await;
    assert!(!client.negotiated());
    assert!(client.extension_header().is_none());

    client.send_text(r#"{"text":"plain"}"#).await;
    let (opcode, payload, compressed) = client.read_data_message().await.expect("echoed message");
    assert_eq!(opcode, 0x1);
    assert!(!compressed, "uncompressed session must not set RSV1");
    let message: ServerMessage = serde_json::from_slice(&payload).expect("decode echo");
    assert_eq!(message.text, "plain");

    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn default_typed_json_route_ignores_a_deflate_offer() {
    let server = TestServer::start(echo_app(false)).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(
        !client.negotiated(),
        "compression must remain opt-in when no option was set"
    );
    assert!(client.extension_header().is_none());

    client.send_text(r#"{"text":"default"}"#).await;
    let (opcode, payload, compressed) = client.read_data_message().await.expect("echoed message");
    assert_eq!(opcode, 0x1);
    assert!(!compressed);
    let message: ServerMessage = serde_json::from_slice(&payload).expect("decode echo");
    assert_eq!(message.text, "default");

    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn typed_json_route_closes_with_invalid_payload_for_bad_json() {
    let server = TestServer::start(echo_app(true)).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    client.send_text("not-json").await;
    let (first, payload) = client.read_raw_frame().await;
    assert_eq!(first & 0x0f, 0x8, "expected a close frame");
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    assert_eq!(code, 1007, "malformed JSON must close with 1007");

    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn typed_json_route_closes_with_unsupported_data_for_binary_over_deflate() {
    let server = TestServer::start(echo_app(true)).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    client.send_binary(&[0xde, 0xad, 0xbe, 0xef]).await;
    let (first, payload) = client.read_raw_frame().await;
    assert_eq!(first & 0x0f, 0x8, "expected a close frame");
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    assert_eq!(
        code, 1003,
        "binary frames on a JSON route must close with 1003"
    );

    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn typed_json_route_preserves_explicit_close_code_over_deflate() {
    let mut app = App::new(());
    app.websocket("/ws")
        .messages::<ClientMessage, ServerMessage>()
        .permessage_deflate(true)
        .handle(close_on_bye)
        .unwrap();
    let server = TestServer::start(app).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    client.send_text(r#"{"text":"bye"}"#).await;
    let (first, payload) = client.read_raw_frame().await;
    assert_eq!(first & 0x0f, 0x8, "expected a close frame");
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    assert_eq!(code, 1001, "server close code should be Away");
    assert_eq!(&payload[2..], b"bye");
    client.send_close(1000).await;

    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn typed_json_route_heartbeat_works_over_deflate() {
    let options = WebSocketOptions::new()
        .permessage_deflate(true)
        .heartbeat_interval(Duration::from_millis(40))
        .idle_timeout(Duration::from_secs(5));
    let server = TestServer::start(echo_app_with_options(options)).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    let (first, payload) = client.read_raw_frame().await;
    assert_eq!(first & 0x0f, 0x9, "expected a heartbeat ping");
    send_frame(&mut client.stream, 0x8A, &payload).await;

    client.send_text(r#"{"text":"hello"}"#).await;
    let (opcode, payload, compressed) = client
        .read_data_message()
        .await
        .expect("echoed message after heartbeat");
    assert_eq!(opcode, 0x1);
    assert!(compressed);
    let message: ServerMessage = serde_json::from_slice(&payload).expect("decode echo");
    assert_eq!(message.text, "hello");

    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn typed_json_route_reports_idle_timeout_over_deflate() {
    let (app, mut errors) = probe_app(true, None, None, Some(Duration::from_millis(100)));
    let server = TestServer::start(app).await;
    let client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    let error = expect_error(&mut errors).await;
    assert!(
        matches!(
            error,
            WebSocketMessageError::Transport(WebSocketSessionError::IdleTimeout)
        ),
        "unexpected error: {error:?}"
    );

    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn typed_json_route_rejects_oversized_decompressed_messages() {
    let (app, mut errors) = probe_app(true, Some(64), None, None);
    let server = TestServer::start(app).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    let large = format!(r#"{{"text":"{}"}}"#, "a".repeat(256));
    client.send_text(&large).await;
    let error = expect_error(&mut errors).await;
    assert!(
        matches!(error, WebSocketMessageError::Transport(_)),
        "oversized compressed message must fail as a transport error"
    );

    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn typed_json_route_enforces_wire_frame_limit_with_deflate_negotiated() {
    let (app, mut errors) = probe_app(true, Some(1024), Some(16), None);
    let server = TestServer::start(app).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    client
        .send_uncompressed_text(r#"{"text":"0123456789abcdef"}"#)
        .await;
    let error = expect_error(&mut errors).await;
    assert!(
        matches!(error, WebSocketMessageError::Transport(_)),
        "oversized wire frame must fail as a transport error"
    );

    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn typed_json_route_reports_malformed_compressed_payload_safely() {
    let (app, mut errors) = probe_app(true, None, None, None);
    let server = TestServer::start(app).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    client.send_compressed_text_frame(b"\xff\xffsecret").await;
    let error = expect_error(&mut errors).await;
    assert!(
        matches!(error, WebSocketMessageError::Transport(_)),
        "malformed compressed payload must be a transport error"
    );
    let rendered = error.to_string();
    assert!(
        !rendered.contains("secret"),
        "error text must not leak payload bytes: {rendered}"
    );

    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn typed_json_route_rejects_a_malformed_deflate_offer() {
    let server = TestServer::start(echo_app(true)).await;
    let (_stream, head) = open_handshake(
        &server,
        "/ws",
        Some("permessage-deflate; server_max_window_bits=\""),
    )
    .await;
    assert!(
        head.starts_with("HTTP/1.1 400"),
        "malformed extension must fail the handshake: {head}"
    );
    server.stop().await;
}

#[test]
fn deflate_route_metadata_stays_manifest_compatible() {
    let app = echo_app(true);
    let json: serde_json::Value =
        serde_json::from_str(&app.contract_manifest_v5_json().expect("manifest json"))
            .expect("manifest value");
    let route = &json["routes"][0];
    assert_eq!(route["kind"], "websocket");
    assert!(route["websocket"]["clientMessage"].is_object());
    assert!(route["websocket"]["serverMessage"].is_object());
    assert!(route["websocket"].get("permessageDeflate").is_none());
}

#[cfg(feature = "websocket-binary")]
async fn messagepack_echo(
    mut session: WebSocketCodecSession<(), (), ClientMessage, ServerMessage, MessagePackCodec>,
) {
    while let Ok(Some(message)) = session.recv().await {
        if session
            .send(ServerMessage { text: message.text })
            .await
            .is_err()
        {
            break;
        }
    }
}

#[cfg(feature = "websocket-binary")]
async fn json_codec_echo(
    mut session: WebSocketCodecSession<(), (), ClientMessage, ServerMessage, JsonWebSocketCodec>,
) {
    while let Ok(Some(message)) = session.recv().await {
        if session
            .send(ServerMessage { text: message.text })
            .await
            .is_err()
        {
            break;
        }
    }
}

#[cfg(feature = "websocket-binary")]
fn messagepack_app(deflate: bool) -> App<()> {
    let mut app = App::new(());
    let route = app
        .websocket("/ws")
        .codec(MessagePackCodec::new().max_message_size(4096))
        .messages::<ClientMessage, ServerMessage>();
    let route = if deflate {
        route.permessage_deflate(true)
    } else {
        route
    };
    route.handle(messagepack_echo).unwrap();
    app
}

#[cfg(feature = "websocket-binary")]
fn json_codec_app() -> App<()> {
    let mut app = App::new(());
    app.websocket("/ws")
        .codec(JsonWebSocketCodec::new())
        .messages::<ClientMessage, ServerMessage>()
        .permessage_deflate(true)
        .handle(json_codec_echo)
        .unwrap();
    app
}

#[cfg(feature = "websocket-binary")]
#[tokio::test]
async fn typed_messagepack_route_negotiates_deflate_and_round_trips_binary_messages() {
    let server = TestServer::start(messagepack_app(true)).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    let payload = rmp_serde::to_vec_named(&ClientMessage {
        text: "hello".to_owned(),
    })
    .expect("encode client message");
    client.send_binary(&payload).await;
    let (opcode, payload, compressed) = client
        .read_data_message()
        .await
        .expect("echoed binary message");
    assert_eq!(opcode, 0x2);
    assert!(compressed, "server binary echo should be compressed");
    let message: ServerMessage = rmp_serde::from_slice(&payload).expect("decode server message");
    assert_eq!(message.text, "hello");

    drop(client);
    server.stop().await;
}

#[cfg(feature = "websocket-binary")]
#[tokio::test]
async fn typed_messagepack_route_falls_back_when_client_does_not_offer_deflate() {
    let server = TestServer::start(messagepack_app(true)).await;
    let mut client = Client::connect(&server, "/ws", false).await;
    assert!(!client.negotiated());

    let payload = rmp_serde::to_vec_named(&ClientMessage {
        text: "plain".to_owned(),
    })
    .expect("encode client message");
    client.send_binary(&payload).await;
    let (opcode, payload, compressed) = client
        .read_data_message()
        .await
        .expect("echoed binary message");
    assert_eq!(opcode, 0x2);
    assert!(!compressed);
    let message: ServerMessage = rmp_serde::from_slice(&payload).expect("decode server message");
    assert_eq!(message.text, "plain");

    drop(client);
    server.stop().await;
}

#[cfg(feature = "websocket-binary")]
#[tokio::test]
async fn typed_json_codec_route_negotiates_deflate_and_round_trips_text_messages() {
    let server = TestServer::start(json_codec_app()).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    client.send_text(r#"{"text":"codec"}"#).await;
    let (opcode, payload, compressed) = client
        .read_data_message()
        .await
        .expect("echoed text message");
    assert_eq!(opcode, 0x1);
    assert!(compressed, "server text echo should be compressed");
    let message: ServerMessage = serde_json::from_slice(&payload).expect("decode server message");
    assert_eq!(message.text, "codec");

    drop(client);
    server.stop().await;
}

#[cfg(feature = "websocket-binary")]
#[tokio::test]
async fn typed_codec_route_closes_with_invalid_payload_for_bad_compressed_message() {
    let server = TestServer::start(messagepack_app(true)).await;
    let mut client = Client::connect(&server, "/ws", true).await;
    assert!(client.negotiated());

    client.send_binary(&[0xc1]).await;
    let (first, payload) = client.read_raw_frame().await;
    assert_eq!(first & 0x0f, 0x8, "expected a close frame");
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    assert_eq!(code, 1007, "invalid codec payload must close with 1007");

    drop(client);
    server.stop().await;
}
