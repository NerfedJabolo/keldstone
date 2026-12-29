#![cfg(feature = "websocket-binary")]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use keldstone::{
    App, Input, JsonSchema, JsonWebSocketCodec, ManagedWebSocket, MessagePackCodec, RawCtx,
    Response, WebSocketCodec, WebSocketCodecError, WebSocketCodecSession, WebSocketError,
    WebSocketOptions, WebSocketSession,
};
use serde::{Deserialize, Serialize};
use support::TestServer;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

mod support;

#[derive(Input)]
struct RoomInput {
    #[input(path)]
    room: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
struct ClientMessage {
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
struct ServerMessage {
    room: String,
    text: String,
}

async fn messagepack_echo(
    mut session: WebSocketCodecSession<
        RoomInput,
        (),
        ClientMessage,
        ServerMessage,
        MessagePackCodec,
    >,
) {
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

fn codec_app(codec: MessagePackCodec) -> App<()> {
    let mut app = App::new(());
    app.websocket("/chat/{room}")
        .name("chat")
        .summary("Chat room")
        .tag("chat")
        .operation_id("chat")
        .input::<RoomInput>()
        .codec(codec)
        .messages::<ClientMessage, ServerMessage>()
        .handle(messagepack_echo)
        .unwrap();
    app
}

fn app() -> App<()> {
    codec_app(MessagePackCodec::new().max_message_size(4096))
}

#[tokio::test]
async fn typed_messagepack_route_round_trips_binary_messages() {
    let server = TestServer::start(app()).await;
    let (mut socket, _) = connect_async(format!("ws://{}/chat/lobby", server.addr))
        .await
        .expect("connect");
    let payload = rmp_serde::to_vec_named(&ClientMessage {
        text: "hello".to_owned(),
    })
    .expect("encode client message");
    socket
        .send(Message::Binary(payload.into()))
        .await
        .expect("send");
    let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("timeout")
        .expect("frame")
        .expect("frame");
    let Message::Binary(payload) = message else {
        panic!("expected binary frame");
    };
    let decoded: ServerMessage = rmp_serde::from_slice(&payload).expect("decode server message");
    assert_eq!(
        decoded,
        ServerMessage {
            room: "lobby".to_owned(),
            text: "hello".to_owned(),
        }
    );
    socket.close(None).await.expect("close");
    server.stop().await;
}

#[tokio::test]
async fn raw_bytes_round_trip_through_codec_session() {
    async fn raw_echo(
        mut session: WebSocketCodecSession<(), (), ClientMessage, ServerMessage, MessagePackCodec>,
    ) {
        while let Ok(Some(payload)) = session.recv_raw().await {
            if session.send_raw(payload).await.is_err() {
                break;
            }
        }
    }

    let mut app = App::new(());
    app.websocket("/raw")
        .codec(MessagePackCodec::new())
        .messages::<ClientMessage, ServerMessage>()
        .handle(raw_echo)
        .unwrap();
    let server = TestServer::start(app).await;
    let (mut socket, _) = connect_async(format!("ws://{}/raw", server.addr))
        .await
        .expect("connect");
    let payload = vec![0xff, 0x00, 0x42, 0x7f];
    socket
        .send(Message::Binary(payload.clone().into()))
        .await
        .expect("send");
    let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("timeout")
        .expect("frame")
        .expect("frame");
    assert_eq!(message, Message::Binary(payload.into()));
    socket.close(None).await.expect("close");
    server.stop().await;
}

#[tokio::test]
async fn invalid_messagepack_payload_closes_with_invalid_payload() {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    let server = TestServer::start(app()).await;
    let (mut socket, _) = connect_async(format!("ws://{}/chat/lobby", server.addr))
        .await
        .expect("connect");
    socket
        .send(Message::Binary(vec![0xc1].into()))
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
async fn unexpected_text_frame_closes_with_unsupported_data() {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    let server = TestServer::start(app()).await;
    let (mut socket, _) = connect_async(format!("ws://{}/chat/lobby", server.addr))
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
    match message {
        Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Unsupported),
        other => panic!("expected close frame, got {other:?}"),
    }
    server.stop().await;
}

#[tokio::test]
async fn oversized_incoming_message_closes_with_message_too_big() {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    let server = TestServer::start(codec_app(MessagePackCodec::new().max_message_size(32))).await;
    let (mut socket, _) = connect_async(format!("ws://{}/chat/lobby", server.addr))
        .await
        .expect("connect");
    let mut payload = rmp_serde::to_vec_named(&ClientMessage {
        text: "hello".to_owned(),
    })
    .expect("encode");
    payload.resize(64, 0);
    socket
        .send(Message::Binary(payload.into()))
        .await
        .expect("send");
    let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("timeout")
        .expect("frame")
        .expect("frame");
    match message {
        Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Size),
        other => panic!("expected close frame, got {other:?}"),
    }
    server.stop().await;
}

#[test]
fn codecs_round_trip_and_enforce_size_limits() {
    let message = ClientMessage {
        text: "hello".to_owned(),
    };
    let codec = MessagePackCodec::new();
    let payload = codec.encode(&message).expect("encode");
    assert_eq!(
        codec.decode::<ClientMessage>(&payload).expect("decode"),
        message
    );
    assert_eq!(
        codec.decode_raw(&payload).expect("raw decode"),
        payload.as_slice()
    );
    assert_eq!(
        codec.encode_raw(&[1, 2, 3]).expect("raw encode"),
        vec![1, 2, 3]
    );
    let mut trailing = payload.clone();
    trailing.push(0);
    assert!(matches!(
        codec.decode::<ClientMessage>(&trailing),
        Err(WebSocketCodecError::Decode {
            codec: "messagepack",
            ..
        })
    ));
    assert!(matches!(
        codec.decode::<ClientMessage>(&[]),
        Err(WebSocketCodecError::Decode {
            codec: "messagepack",
            ..
        })
    ));
    let metadata = codec.metadata();
    assert_eq!(metadata.name, "messagepack");
    assert_eq!(metadata.content_type, "application/msgpack");
    assert_eq!(metadata.frame, keldstone::WebSocketFrameKind::Binary);
    assert_eq!(metadata.max_message_bytes, 1024 * 1024);

    let json = JsonWebSocketCodec::new();
    let json_payload = json.encode(&message).expect("json encode");
    assert_eq!(
        json.decode::<ClientMessage>(&json_payload)
            .expect("json decode"),
        message
    );
    assert_eq!(json.metadata().frame, keldstone::WebSocketFrameKind::Text);

    let limited = MessagePackCodec::new().max_message_size(8);
    let oversized = ClientMessage {
        text: "this message is too large".to_owned(),
    };
    assert!(matches!(
        limited.encode(&oversized),
        Err(WebSocketCodecError::MessageTooLarge { limit: 8, .. })
    ));
    let payload = rmp_serde::to_vec_named(&oversized).expect("encode fixture");
    assert!(matches!(
        limited.decode::<ClientMessage>(&payload),
        Err(WebSocketCodecError::MessageTooLarge { limit: 8, .. })
    ));
    assert!(matches!(
        limited.decode_raw(&payload),
        Err(WebSocketCodecError::MessageTooLarge { limit: 8, .. })
    ));
}

#[test]
fn codec_route_metadata_is_exported_in_catalog_and_manifest() {
    let app = app();
    let catalog = app.route_catalog();
    let route = &catalog.routes()[0];
    let contract = route.contract.as_ref().expect("websocket contract");
    let codec = contract
        .websocket
        .as_ref()
        .expect("websocket metadata")
        .codec
        .as_ref()
        .expect("codec metadata");
    assert_eq!(codec.name, "messagepack");
    assert_eq!(codec.content_type, "application/msgpack");
    assert_eq!(codec.frame, keldstone::WebSocketFrameKind::Binary);
    assert_eq!(codec.max_message_bytes, 4096);

    let manifest = app.contract_manifest_v5().expect("manifest");
    let manifest_codec = manifest.routes[0]
        .contract
        .websocket
        .as_ref()
        .expect("websocket contract")
        .codec
        .as_ref()
        .expect("codec metadata");
    assert_eq!(manifest_codec, codec);

    let json: serde_json::Value =
        serde_json::from_str(&app.contract_manifest_v5_json().expect("manifest json"))
            .expect("value");
    let route = &json["routes"][0];
    assert_eq!(route["kind"], "websocket");
    assert_eq!(route["websocket"]["codec"]["name"], "messagepack");
    assert_eq!(
        route["websocket"]["codec"]["contentType"],
        "application/msgpack"
    );
    assert_eq!(route["websocket"]["codec"]["frame"], "binary");
    assert_eq!(route["websocket"]["codec"]["maxMessageBytes"], 4096);
}

#[cfg(feature = "openapi")]
#[test]
fn openapi_exposes_codec_metadata() {
    let app = app();
    let api = app.openapi().expect("openapi");
    let operation = &api.document()["paths"]["/chat/{room}"]["get"];
    assert_eq!(
        operation["x-keldstone-websocket"]["codec"]["name"],
        "messagepack"
    );
    assert_eq!(
        operation["x-keldstone-websocket"]["codec"]["contentType"],
        "application/msgpack"
    );
    assert_eq!(
        operation["x-keldstone-websocket"]["codec"]["frame"],
        "binary"
    );
    assert_eq!(
        operation["x-keldstone-websocket"]["codec"]["maxMessageBytes"],
        4096
    );
}

async fn json_echo(mut session: WebSocketSession<(), (), ClientMessage, ServerMessage>) {
    while let Ok(Some(message)) = session.recv().await {
        if session
            .send(ServerMessage {
                room: "json".to_owned(),
                text: message.text,
            })
            .await
            .is_err()
        {
            break;
        }
    }
}

async fn json_codec_echo(
    mut session: WebSocketCodecSession<(), (), ClientMessage, ServerMessage, JsonWebSocketCodec>,
) {
    while let Ok(Some(message)) = session.recv().await {
        if session
            .send(ServerMessage {
                room: "json-codec".to_owned(),
                text: message.text,
            })
            .await
            .is_err()
        {
            break;
        }
    }
}

#[tokio::test]
async fn json_codec_route_uses_text_frames() {
    let mut app = App::new(());
    app.websocket("/json-codec")
        .codec(JsonWebSocketCodec::new())
        .messages::<ClientMessage, ServerMessage>()
        .handle(json_codec_echo)
        .unwrap();
    let server = TestServer::start(app).await;
    let (mut socket, _) = connect_async(format!("ws://{}/json-codec", server.addr))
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
    assert_eq!(value["room"], "json-codec");
    assert_eq!(value["text"], "hello");
    socket.close(None).await.expect("close");
    server.stop().await;
}

#[tokio::test]
async fn default_json_typed_route_remains_unchanged_alongside_codec_routes() {
    let mut app = app();
    app.websocket("/json")
        .messages::<ClientMessage, ServerMessage>()
        .handle(json_echo)
        .unwrap();
    let server = TestServer::start(app).await;
    let (mut socket, _) = connect_async(format!("ws://{}/json", server.addr))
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
    assert_eq!(value["room"], "json");
    assert_eq!(value["text"], "hello");
    socket.close(None).await.expect("close");
    server.stop().await;

    let mut app = App::new(());
    app.websocket("/json")
        .messages::<ClientMessage, ServerMessage>()
        .handle(json_echo)
        .unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&app.contract_manifest_v5_json().expect("manifest json"))
            .expect("value");
    assert!(json["routes"][0]["websocket"].get("codec").is_none());
}

async fn managed_binary_echo(ctx: RawCtx<()>) -> Result<Response, WebSocketError> {
    keldstone::websocket::accept_with_options(
        &ctx.request,
        WebSocketOptions::new(),
        |mut socket: ManagedWebSocket| async move {
            while let Ok(Some(message)) = socket.recv().await {
                match message {
                    Message::Binary(payload) => {
                        if socket.send(Message::Binary(payload)).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => {
                        let _ = socket.close().await;
                        break;
                    }
                    _ => {}
                }
            }
        },
    )
}

#[tokio::test]
async fn raw_managed_websocket_binary_frames_are_retained() {
    let mut app = App::new(());
    app.get("/managed-binary")
        .handle_raw(managed_binary_echo)
        .unwrap();
    let server = TestServer::start(app).await;
    let (mut socket, _) = connect_async(format!("ws://{}/managed-binary", server.addr))
        .await
        .expect("connect");
    let payload = vec![0xde, 0xad, 0xbe, 0xef];
    socket
        .send(Message::Binary(payload.clone().into()))
        .await
        .expect("send");
    let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("timeout")
        .expect("frame")
        .expect("frame");
    assert_eq!(message, Message::Binary(payload.into()));
    socket.close(None).await.expect("close");
    server.stop().await;
}
