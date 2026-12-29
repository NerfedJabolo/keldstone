#![cfg(feature = "websocket")]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::StatusCode;
use keldstone::{App, Ctx, Input, JsonSchema, ProblemDetails, WebSocketSession};
use serde::{Deserialize, Serialize};
use support::{TestServer, send};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

mod support;

#[derive(Input)]
struct RoomInput {
    #[input(path)]
    room: String,
    #[input(query)]
    name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ClientMessage {
    text: String,
}

#[derive(Serialize, JsonSchema)]
struct ServerMessage {
    room: String,
    text: String,
}

async fn echo(mut session: WebSocketSession<RoomInput, (), ClientMessage, ServerMessage>) {
    let _name = session.input.name.as_deref();
    while let Ok(Some(message)) = session.recv().await {
        let room = session.room.clone();
        if session
            .send(ServerMessage {
                room,
                text: message.text,
            })
            .await
            .is_err()
        {
            break;
        }
    }
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.websocket("/chat/{room}")
        .name("chat")
        .summary("Chat room")
        .tag("chat")
        .operation_id("chat")
        .input::<RoomInput>()
        .messages::<ClientMessage, ServerMessage>()
        .handle(echo)
        .unwrap();
    app
}

#[tokio::test]
async fn typed_websocket_round_trips_json_messages() {
    let server = TestServer::start(app()).await;
    let (mut socket, _) = connect_async(format!("ws://{}/chat/lobby?name=alice", server.addr))
        .await
        .expect("connect");
    socket
        .send(Message::Text(r#"{"text":"hello"}"#.into()))
        .await
        .expect("send");
    let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("timeout")
        .expect("frame")
        .expect("frame");
    let Message::Text(text) = message else {
        panic!("expected text frame");
    };
    let value: serde_json::Value = serde_json::from_str(&text).expect("json");
    assert_eq!(value["room"], "lobby");
    assert_eq!(value["text"], "hello");
    socket.close(None).await.expect("close");
    server.stop().await;
}

#[tokio::test]
async fn typed_websocket_guard_rejects_before_upgrade() {
    async fn deny(_ctx: Ctx<RoomInput, ()>) -> Result<Ctx<RoomInput, ()>, ProblemDetails> {
        Err(ProblemDetails::new(
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
        ))
    }

    let mut app = App::new(());
    app.websocket("/private/{room}")
        .input::<RoomInput>()
        .messages::<ClientMessage, ServerMessage>()
        .guard(deny)
        .handle(echo)
        .unwrap();
    let server = TestServer::start(app).await;
    let response = send(
        server.addr,
        "GET",
        "/private/lobby",
        &[
            ("Connection", "Upgrade"),
            ("Upgrade", "websocket"),
            ("Sec-WebSocket-Version", "13"),
            ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ],
        b"",
    )
    .await;
    assert_eq!(response.status, 401);
    server.stop().await;
}

#[tokio::test]
async fn typed_websocket_malformed_json_closes_with_invalid_payload() {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    let server = TestServer::start(app()).await;
    let (mut socket, _) = connect_async(format!("ws://{}/chat/lobby", server.addr))
        .await
        .expect("connect");
    socket
        .send(Message::Text("not-json".into()))
        .await
        .expect("send");
    let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("timeout")
        .expect("frame")
        .expect("frame");
    match message {
        Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Invalid),
        other => panic!("expected close frame, got {other:?}"),
    }
    server.stop().await;
}

#[tokio::test]
async fn typed_websocket_negotiates_declared_subprotocol() {
    use keldstone::WebSocketOptions;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let mut app = App::new(());
    app.websocket("/chat/{room}")
        .input::<RoomInput>()
        .messages::<ClientMessage, ServerMessage>()
        .options(WebSocketOptions::new().protocols(["chat"]))
        .handle(echo)
        .unwrap();
    let manifest = app.contract_manifest_v5().expect("manifest");
    assert_eq!(
        manifest.routes[0]
            .contract
            .websocket
            .as_ref()
            .expect("websocket")
            .subprotocols,
        ["chat"]
    );
    let server = TestServer::start(app).await;
    let mut request = format!("ws://{}/chat/lobby", server.addr)
        .into_client_request()
        .expect("request");
    request.headers_mut().insert(
        "sec-websocket-protocol",
        http::HeaderValue::from_static("chat"),
    );
    let (mut socket, response) = connect_async(request).await.expect("connect");
    assert_eq!(
        response
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|value| value.to_str().ok()),
        Some("chat")
    );
    socket.close(None).await.expect("close");
    server.stop().await;
}

#[tokio::test]
async fn route_catalog_and_manifest_v5_include_websocket_routes() {
    let app = app();
    let catalog = app.route_catalog();
    assert_eq!(catalog.routes().len(), 1);
    let route = &catalog.routes()[0];
    assert_eq!(route.kind, keldstone::RouteKind::WebSocket);
    assert_eq!(route.path, "/chat/{room}");
    assert_eq!(route.operation_id.as_deref(), Some("chat"));
    let contract = route.contract.as_ref().expect("websocket contract");
    assert!(contract.websocket.is_some());
    assert!(contract.response.is_none());

    let manifest = app.contract_manifest_v5().expect("manifest v5");
    assert_eq!(manifest.version, 5);
    assert_eq!(manifest.routes.len(), 1);
    let route = &manifest.routes[0];
    assert_eq!(route.kind, keldstone::RouteTransport::WebSocket);
    assert_eq!(route.method, "GET");
    assert_eq!(route.path, "/chat/{room}");
    assert_eq!(route.operation_id, "chat");
    assert!(route.contract.websocket.is_some());

    let v4 = app.contract_manifest_v4().expect("v4");
    assert!(v4.routes.is_empty());

    let json: serde_json::Value =
        serde_json::from_str(&app.contract_manifest_v5_json().expect("json")).expect("value");
    let route = &json["routes"][0];
    assert_eq!(route["kind"], "websocket");
    assert_eq!(route["method"], "GET");
    assert!(route["websocket"]["clientMessage"].is_object());
    assert!(route["websocket"]["serverMessage"].is_object());
    assert!(route.get("response").is_none());
    assert!(route.get("responseKind").is_none());
    assert!(route.get("mediaType").is_none());
    assert!(route.get("requestStream").is_none());
}

#[cfg(feature = "openapi")]
#[test]
fn openapi_exposes_websocket_extension() {
    let app = app();
    let api = app.openapi().expect("openapi");
    let operation = &api.document()["paths"]["/chat/{room}"]["get"];
    assert_eq!(operation["operationId"], "chat");
    assert_eq!(
        operation["x-keldstone-websocket"]["subprotocols"],
        serde_json::json!([])
    );
    assert!(operation["x-keldstone-websocket"]["clientMessage"].is_object());
    assert!(operation["x-keldstone-websocket"]["serverMessage"].is_object());
    assert_eq!(
        operation["responses"]["101"]["description"],
        "Switching Protocols"
    );
}

#[cfg(feature = "websocket-http2")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_websocket_round_trips_over_http2_extended_connect() {
    use bytes::Bytes;
    use http::Method;
    use keldstone::{Http2Config, ServerConfig, TransportConfig};
    use tokio::net::TcpStream;

    let (server, handle) = app()
        .bind_transport(
            "127.0.0.1:0",
            ServerConfig::default(),
            TransportConfig::new().http2(Http2Config::new()),
        )
        .await
        .expect("bind");
    let addr = handle.local_addr();
    let server_task = tokio::spawn(server.serve());
    let tcp = TcpStream::connect(addr).await.expect("connect");
    let (mut sender, connection) = h2::client::handshake(tcp).await.expect("h2");
    let connection_task = tokio::spawn(async move {
        let _ = connection.await;
    });
    let mut request = http::Request::builder()
        .method(Method::CONNECT)
        .uri(format!("http://localhost:{}/chat/lobby", addr.port()))
        .header("sec-websocket-version", "13")
        .body(())
        .expect("request");
    request
        .extensions_mut()
        .insert(h2::ext::Protocol::from_static("websocket"));
    let (response, mut send) = sender.send_request(request, false).expect("send");
    let response = tokio::time::timeout(Duration::from_secs(2), response)
        .await
        .expect("timeout")
        .expect("response");
    assert_eq!(response.status(), 200);
    let mut recv = response.into_body();
    let payload = br#"{"text":"h2"}"#;
    send.send_data(Bytes::from(masked_text_frame(payload)), false)
        .expect("data");
    let data = tokio::time::timeout(Duration::from_secs(2), recv.data())
        .await
        .expect("timeout")
        .expect("data frame")
        .expect("data");
    let text = String::from_utf8_lossy(&data);
    assert!(text.contains("lobby"), "{text}");
    assert!(text.contains("h2"), "{text}");
    drop(sender);
    connection_task.abort();
    handle.shutdown();
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[cfg(feature = "websocket-http2")]
fn masked_text_frame(payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x81];
    if payload.len() < 126 {
        frame.push(0x80 | payload.len() as u8);
    } else {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    let mask = [0x12, 0x34, 0x56, 0x78];
    frame.extend_from_slice(&mask);
    for (index, byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask[index % 4]);
    }
    frame
}
