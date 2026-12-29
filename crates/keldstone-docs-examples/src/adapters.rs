//! UDS, in-process invocation, the Tower bridge, Lambda, and typed WebSockets.
//!
//! Backs `docs/recipes.md#transports-and-adapters`,
//! `docs/integrations.md#wave-four-operations-adapters`,
//! `docs/framework.md#typed-websocket-routes`, and the `keldstone-tower` and
//! `keldstone-lambda` README usage sections.

use std::convert::Infallible;
use std::error::Error;
use std::future::poll_fn;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use keldstone::testing::TestClient;
use keldstone::{
    App, Ctx, Input, MessagePackCodec, ServerConfig, Text, WebSocketCodecSession, WebSocketOptions,
};
use keldstone_lambda::LambdaAdapter;
use keldstone_tower::{KeldstoneService, TowerRoute};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower::Service;
use tower::service_fn;

/// A minimal app used by the transport adapters.
pub fn mini_app() -> App<()> {
    let mut app = App::new(());
    app.get("/hello")
        .input::<()>()
        .handle(hello)
        .expect("valid route");
    app
}

async fn hello(_ctx: Ctx<(), ()>) -> Text<String> {
    Text("hello over adapters".to_owned())
}

/// Invoke the app through the production in-process client.
pub async fn in_process_demo() -> Result<(), Box<dyn Error>> {
    let client = mini_app().in_process_client();
    let response = client.get("/hello").send().await?;
    if response.status().as_u16() != 200 || response.text()? != "hello over adapters" {
        return Err("in-process invocation returned an unexpected response".into());
    }
    Ok(())
}

/// Serve the app on a temporary Unix-domain socket and send one raw request.
#[cfg(unix)]
pub async fn uds_demo() -> Result<(), Box<dyn Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let directory = keldstone_testkit::TempDir::new("docs-uds").map_err(std::io::Error::other)?;
    let socket = directory.path().join("app.sock");
    let (server, handle) = mini_app()
        .bind_uds(&socket, ServerConfig::default())
        .await?;
    let task = tokio::spawn(server.serve());

    let exchange = async {
        let mut stream = tokio::net::UnixStream::connect(&socket).await?;
        stream
            .write_all(b"GET /hello HTTP/1.1\r\nHost: docs-example\r\nConnection: close\r\n\r\n")
            .await?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        Ok::<_, std::io::Error>(raw)
    };
    let raw = tokio::time::timeout(Duration::from_secs(2), exchange).await??;
    handle.shutdown();
    task.await??;
    let text = String::from_utf8_lossy(&raw);
    if !text.starts_with("HTTP/1.1 200") || !text.ends_with("hello over adapters") {
        return Err(format!("unexpected UDS response: {text}").into());
    }
    Ok(())
}

/// Bridge a Tower service in both directions.
pub async fn tower_demo() -> Result<(), Box<dyn Error>> {
    let upstream = service_fn(|request: http::Request<Full<Bytes>>| async move {
        let body = request.into_body().into_inner().unwrap_or_default();
        let response = http::Response::builder()
            .status(202)
            .header("x-served-by", "tower")
            .body(Full::new(body))
            .expect("valid fixture response");
        Ok::<_, Infallible>(response)
    });
    let mut app = App::new(());
    app.post("/mounted").handle_raw(
        TowerRoute::new(upstream)
            .max_request_body(64 * 1024)
            .max_response_body(256 * 1024),
    )?;
    let response = TestClient::new(app)
        .post("/mounted")
        .body(b"hello tower".to_vec())
        .send()
        .await?;
    if response.status().as_u16() != 202
        || response
            .header("x-served-by")
            .and_then(|value| value.to_str().ok())
            != Some("tower")
        || response.text()? != "hello tower"
    {
        return Err("forward Tower bridge did not preserve the response".into());
    }

    // Reverse: expose a Keldstone app as a buffered Tower service.
    let mut service = KeldstoneService::new(mini_app())
        .max_request_body(64 * 1024)
        .max_response_body(256 * 1024);
    let request = http::Request::builder()
        .uri("/hello")
        .body(Full::new(Bytes::new()))?;
    poll_fn(|cx| {
        <KeldstoneService<()> as Service<http::Request<Full<Bytes>>>>::poll_ready(&mut service, cx)
    })
    .await
    .expect("service is always ready");
    let response = service.call(request).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    if status.as_u16() != 200 || body.as_ref() != b"hello over adapters" {
        return Err("reverse Tower bridge returned an unexpected response".into());
    }
    Ok(())
}

/// Invoke the app through API Gateway HTTP API v2 and REST proxy v1 events.
pub async fn lambda_demo() -> Result<(), Box<dyn Error>> {
    let adapter = LambdaAdapter::new(mini_app());
    let v2 = json!({
        "version": "2.0",
        "rawPath": "/hello",
        "rawQueryString": "",
        "requestContext": { "http": { "method": "GET" } }
    });
    let response: Value = adapter.invoke_value(v2).await?;
    if response["statusCode"] != 200 || response["body"] != "hello over adapters" {
        return Err(format!("unexpected v2 Lambda response: {response}").into());
    }
    let v1 = json!({
        "version": "1.0",
        "httpMethod": "GET",
        "path": "/hello"
    });
    let response: Value = adapter.invoke_value(v1).await?;
    if response["statusCode"] != 200 || response["body"] != "hello over adapters" {
        return Err(format!("unexpected v1 Lambda response: {response}").into());
    }
    Ok(())
}

/// Handshake input for the typed WebSocket route.
#[derive(Input)]
pub struct RoomInput {
    /// Room name from the path.
    #[input(path)]
    pub room: String,
}

/// Example client message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, keldstone::JsonSchema)]
pub struct ClientMessage {
    /// Message text.
    pub text: String,
}

/// Example server message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, keldstone::JsonSchema)]
pub struct ServerMessage {
    /// Echoed room name.
    pub room: String,
    /// Echoed text.
    pub text: String,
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

/// Build an app with a MessagePack binary WebSocket route.
pub fn websocket_app() -> App<()> {
    let mut app = App::new(());
    app.websocket("/chat/{room}")
        .name("chat")
        .summary("Chat room")
        .tag("chat")
        .operation_id("chat")
        .input::<RoomInput>()
        .codec(MessagePackCodec::new().max_message_size(4096))
        .messages::<ClientMessage, ServerMessage>()
        .options(WebSocketOptions::new().protocols(["chat"]))
        .handle(messagepack_echo)
        .expect("valid websocket route");
    app
}

/// Verify the binary WebSocket route compiles and exports codec metadata.
pub fn websocket_metadata() -> Result<(), Box<dyn Error>> {
    let app = websocket_app();
    let manifest: Value = serde_json::from_str(&app.contract_manifest_v5_json()?)?;
    let route = &manifest["routes"][0];
    if route["kind"] != "websocket" {
        return Err("websocket route was not exported as a websocket kind".into());
    }
    let codec = &route["websocket"]["codec"];
    if codec["name"] != "messagepack"
        || codec["contentType"] != "application/msgpack"
        || codec["frame"] != "binary"
        || codec["maxMessageBytes"] != 4096
    {
        return Err(format!("unexpected websocket codec metadata: {codec}").into());
    }
    if route["websocket"]["subprotocols"] != json!(["chat"]) {
        return Err("websocket subprotocol metadata was not exported".into());
    }
    Ok(())
}

/// Run all adapter demos and return a summary.
pub async fn run() -> Result<String, Box<dyn Error>> {
    in_process_demo().await?;
    tower_demo().await?;
    lambda_demo().await?;
    websocket_metadata()?;
    #[cfg(unix)]
    uds_demo().await?;
    Ok("in-process, UDS, Tower bridge, Lambda adapter, and WebSocket metadata verified".to_owned())
}
