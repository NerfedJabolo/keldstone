#![cfg(all(feature = "websocket-http2", feature = "websocket-deflate"))]

use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use keldstone::websocket::{
    DeflateWebSocket, DeflateWebSocketOptions, Message, accept_deflate_with_options,
};
use keldstone::{App, Http2Config, IntoResponse, RawCtx, Response, ServerConfig, TransportConfig};
use tokio::net::TcpStream;
use tokio::time::timeout;
use ws_pmd::{ClientConfig, ClientOffer, DecompressedLimit, EncoderConfig, PmdComposition};

const IO_TIMEOUT: Duration = Duration::from_secs(2);

async fn echo(mut socket: DeflateWebSocket) {
    while let Ok(Some(message)) = socket.recv().await {
        match message {
            Message::Text(text) => {
                if socket.send(Message::text(text)).await.is_err() {
                    return;
                }
            }
            Message::Binary(bytes) => {
                if socket.send(Message::binary(bytes)).await.is_err() {
                    return;
                }
            }
            Message::Close(_) => return,
            _ => {}
        }
    }
}

async fn upgrade(ctx: RawCtx<()>) -> Response {
    match accept_deflate_with_options(&ctx.request, DeflateWebSocketOptions::new(), echo) {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

fn masked_frame(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![first];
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
async fn h2_extended_connect_negotiates_permessage_deflate() {
    let mut app = App::new(());
    app.connect("/ws").handle_raw(upgrade).unwrap();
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
    let tcp = TcpStream::connect(addr).await.unwrap();
    let (mut sender, connection) = h2::client::handshake(tcp).await.unwrap();
    let connection_task = tokio::spawn(async move {
        let _ = connection.await;
    });
    let mut headers = HeaderMap::new();
    headers.insert("sec-websocket-version", HeaderValue::from_static("13"));
    let offer = ClientOffer::install(
        ClientConfig::new()
            .server_no_context_takeover(true)
            .client_no_context_takeover(true),
        &mut headers,
    )
    .unwrap();
    let handshake = offer.seal(&headers).unwrap();
    let mut request = Request::builder()
        .method(Method::CONNECT)
        .uri(format!("http://localhost:{}/ws", addr.port()))
        .body(())
        .unwrap();
    request.headers_mut().extend(headers);
    request
        .extensions_mut()
        .insert(h2::ext::Protocol::from_static("websocket"));
    let (response, mut send) = sender.send_request(request, false).unwrap();
    let response = timeout(IO_TIMEOUT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let negotiated = handshake
        .finish(response.headers(), PmdComposition::Compatible)
        .unwrap()
        .expect("server selected permessage-deflate");
    let (mut encoder, mut decoder) = negotiated.into_codecs(EncoderConfig::new());
    let payload = encoder
        .prepare_message(b"compressed over h2")
        .unwrap()
        .commit();
    let mut recv = response.into_body();
    send.send_data(Bytes::from(masked_frame(0xC1, &payload)), false)
        .unwrap();
    let mut data = Vec::new();
    loop {
        let chunk = timeout(IO_TIMEOUT, recv.data())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        data.extend_from_slice(&chunk);
        if data.len() >= 2 {
            let length = usize::from(data[1] & 0x7f);
            let header = if length == 126 { 4 } else { 2 };
            let length = if length == 126 {
                usize::from(u16::from_be_bytes([data[2], data[3]]))
            } else {
                length
            };
            if data.len() >= header + length {
                break;
            }
        }
    }
    let (first, payload) = parse_server_frame(&data);
    assert_eq!(first & 0x40, 0x40, "server echo should be compressed");
    let decoded = decoder
        .decompress(payload, true, DecompressedLimit::bytes(1024))
        .unwrap();
    assert_eq!(decoded, b"compressed over h2");

    drop(sender);
    connection_task.abort();
    handle.shutdown();
    let _ = timeout(IO_TIMEOUT, server_task).await;
}
