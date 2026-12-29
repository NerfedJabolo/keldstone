#![cfg(feature = "websocket-http2")]

use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use keldstone::websocket::{
    ManagedWebSocket, Message, WebSocket, WebSocketOptions, accept, accept_with_options,
};
use keldstone::{
    App, Http2Config, RawCtx, Response, ServerConfig, TransportConfig, WebSocketError,
};
use tokio::net::TcpStream;
use tokio::time::timeout;

const IO_TIMEOUT: Duration = Duration::from_secs(2);

async fn echo(mut socket: WebSocket) {
    while let Some(Ok(message)) = socket.next().await {
        match message {
            Message::Text(text) => {
                if socket.send(Message::text(text)).await.is_err() {
                    return;
                }
            }
            Message::Close(_) => return,
            _ => {}
        }
    }
}

async fn upgrade(ctx: RawCtx<()>) -> Result<Response, WebSocketError> {
    accept(&ctx.request, echo)
}

async fn chat(mut socket: ManagedWebSocket) {
    while let Ok(Some(Message::Text(text))) = socket.recv().await {
        if socket.send(Message::text(text)).await.is_err() {
            return;
        }
    }
}

async fn upgrade_chat(ctx: RawCtx<()>) -> Result<Response, WebSocketError> {
    accept_with_options(&ctx.request, WebSocketOptions::new().protocol("chat"), chat)
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.connect("/ws").handle_raw(upgrade).unwrap();
    app.connect("/chat").handle_raw(upgrade_chat).unwrap();
    app
}

fn masked_text_frame(payload: &str) -> Vec<u8> {
    let payload = payload.as_bytes();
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

fn parse_server_frame(payload: &[u8]) -> (u8, &[u8]) {
    let first = payload[0];
    let mut length = usize::from(payload[1] & 0x7f);
    let mut offset = 2;
    if length == 126 {
        length = usize::from(u16::from_be_bytes([payload[2], payload[3]]));
        offset = 4;
    }
    (first, &payload[offset..offset + length])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_extended_connect_websocket_round_trip() {
    let (server, handle) = app()
        .bind_transport(
            "127.0.0.1:0",
            ServerConfig::default(),
            TransportConfig::new().http2(Http2Config::new()),
        )
        .await
        .unwrap();
    let addr = handle.local_addr();
    let server_task = tokio::spawn(server.serve());
    let tcp = TcpStream::connect(addr).await.unwrap();
    let (mut sender, connection) = h2::client::handshake(tcp).await.unwrap();
    let connection_task = tokio::spawn(async move {
        let _ = connection.await;
    });

    let mut request = http::Request::builder()
        .method(Method::CONNECT)
        .uri(format!("http://localhost:{}/ws", addr.port()))
        .header("sec-websocket-version", "13")
        .body(())
        .unwrap();
    request
        .extensions_mut()
        .insert(h2::ext::Protocol::from_static("websocket"));
    let (response, mut send) = sender.send_request(request, false).unwrap();
    let response = timeout(IO_TIMEOUT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("sec-websocket-accept").is_none());
    assert!(response.headers().get("upgrade").is_none());
    assert!(response.headers().get("connection").is_none());

    let mut recv = response.into_body();
    send.send_data(Bytes::from(masked_text_frame("hello")), false)
        .unwrap();
    let data = timeout(IO_TIMEOUT, recv.data())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let (first, payload) = parse_server_frame(&data);
    assert_eq!(first & 0x0f, 0x1);
    assert_eq!(payload, b"hello");

    drop(sender);
    connection_task.abort();
    handle.shutdown();
    let _ = timeout(IO_TIMEOUT, server_task).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_websocket_negotiates_subprotocols() {
    let (server, handle) = app()
        .bind_transport(
            "127.0.0.1:0",
            ServerConfig::default(),
            TransportConfig::new().http2(Http2Config::new()),
        )
        .await
        .unwrap();
    let addr = handle.local_addr();
    let server_task = tokio::spawn(server.serve());
    let tcp = TcpStream::connect(addr).await.unwrap();
    let (mut sender, connection) = h2::client::handshake(tcp).await.unwrap();
    let connection_task = tokio::spawn(async move {
        let _ = connection.await;
    });
    let mut request = http::Request::builder()
        .method(Method::CONNECT)
        .uri(format!("http://localhost:{}/chat", addr.port()))
        .header("sec-websocket-version", "13")
        .header("sec-websocket-protocol", "other, chat")
        .body(())
        .unwrap();
    request
        .extensions_mut()
        .insert(h2::ext::Protocol::from_static("websocket"));
    let (response, _send) = sender.send_request(request, false).unwrap();
    let response = timeout(IO_TIMEOUT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|value| value.to_str().ok()),
        Some("chat")
    );
    drop(sender);
    connection_task.abort();
    handle.shutdown();
    let _ = timeout(IO_TIMEOUT, server_task).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_connect_without_protocol_is_still_rejected() {
    let (server, handle) = app()
        .bind_transport(
            "127.0.0.1:0",
            ServerConfig::default(),
            TransportConfig::new().http2(Http2Config::new()),
        )
        .await
        .unwrap();
    let addr = handle.local_addr();
    let server_task = tokio::spawn(server.serve());
    let tcp = TcpStream::connect(addr).await.unwrap();
    let (mut sender, connection) = h2::client::handshake(tcp).await.unwrap();
    let connection_task = tokio::spawn(async move {
        let _ = connection.await;
    });
    let request = http::Request::builder()
        .method(Method::CONNECT)
        .uri(format!("http://localhost:{}/ws", addr.port()))
        .body(())
        .unwrap();
    let (response, _send) = sender.send_request(request, true).unwrap();
    let response = timeout(IO_TIMEOUT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    drop(sender);
    connection_task.abort();
    handle.shutdown();
    let _ = timeout(IO_TIMEOUT, server_task).await;
}
