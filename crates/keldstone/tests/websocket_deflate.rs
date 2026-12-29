#![cfg(feature = "websocket-deflate")]

use http::header::{HeaderMap, HeaderName, HeaderValue};
use keldstone::websocket::{
    DeflateWebSocket, DeflateWebSocketOptions, Message, accept_deflate_with_options,
};
use keldstone::{App, IntoResponse, RawCtx, Response};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use ws_pmd::{ClientConfig, ClientOffer, DecompressedLimit, EncoderConfig, PmdComposition};

use support::TestServer;

mod support;

async fn echo(mut socket: DeflateWebSocket) {
    loop {
        match socket.recv().await {
            Ok(Some(Message::Text(text))) => {
                if socket.send(Message::text(text)).await.is_err() {
                    return;
                }
            }
            Ok(Some(Message::Binary(bytes))) => {
                if socket.send(Message::binary(bytes)).await.is_err() {
                    return;
                }
            }
            Ok(Some(Message::Close(_))) | Ok(None) | Err(_) => return,
            Ok(Some(_)) => {}
        }
    }
}

async fn upgrade(ctx: RawCtx<()>) -> Response {
    match accept_deflate_with_options(&ctx.request, DeflateWebSocketOptions::new(), echo) {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.get("/ws").handle_raw(upgrade).unwrap();
    app
}

async fn read_head(stream: &mut TcpStream) -> String {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 512];
    loop {
        let read = stream.read(&mut chunk).await.unwrap();
        assert!(read > 0, "connection closed during handshake");
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
            let leftover = buffer[end + 4..].to_vec();
            assert!(leftover.is_empty(), "unexpected frame bytes with handshake");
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
    stream.read_exact(&mut first).await.unwrap();
    let mut length = u64::from(first[1] & 0x7f);
    if length == 126 {
        let mut extended = [0_u8; 2];
        stream.read_exact(&mut extended).await.unwrap();
        length = u64::from(u16::from_be_bytes(extended));
    } else if length == 127 {
        let mut extended = [0_u8; 8];
        stream.read_exact(&mut extended).await.unwrap();
        length = u64::from_be_bytes(extended);
    }
    let masked = first[1] & 0x80 != 0;
    let mask = if masked {
        let mut mask = [0_u8; 4];
        stream.read_exact(&mut mask).await.unwrap();
        Some(mask)
    } else {
        None
    };
    let mut payload = vec![0_u8; length as usize];
    stream.read_exact(&mut payload).await.unwrap();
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
    } else {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    let mask = [0x12, 0x34, 0x56, 0x78];
    frame.extend_from_slice(&mask);
    for (index, byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask[index % 4]);
    }
    stream.write_all(&frame).await.unwrap();
    stream.flush().await.unwrap();
}

async fn connect_ws(
    server: &TestServer,
    offer_deflate: bool,
) -> (TcpStream, Option<(ws_pmd::Encoder, ws_pmd::Decoder)>) {
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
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
    let mut request = String::from(
        "GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n",
    );
    for value in request_headers.get_all("sec-websocket-extensions") {
        request.push_str("Sec-WebSocket-Extensions: ");
        request.push_str(value.to_str().unwrap());
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let head = read_head(&mut stream).await;
    assert!(
        head.starts_with("HTTP/1.1 101"),
        "handshake response: {head}"
    );
    let response_headers = parse_headers(&head);
    let codecs = handshake.map(|handshake| {
        let negotiated = handshake
            .finish(&response_headers, PmdComposition::Compatible)
            .unwrap()
            .expect("server selected permessage-deflate");
        negotiated.into_codecs(EncoderConfig::new())
    });
    (stream, codecs)
}

#[tokio::test]
async fn negotiates_permessage_deflate_and_echoes_messages() {
    let server = TestServer::start(app()).await;
    let (mut stream, codecs) = connect_ws(&server, true).await;
    let (mut encoder, mut decoder) = codecs.unwrap();
    let payload = encoder
        .prepare_message(b"compressed hello")
        .unwrap()
        .commit();
    send_frame(&mut stream, 0xC1, &payload).await;
    let (first, mut response) = read_frame(&mut stream).await;
    assert_eq!(first & 0x40, 0x40, "server echo should be compressed");
    let decoded = decoder
        .decompress(&response, true, DecompressedLimit::bytes(1024))
        .unwrap();
    response.clear();
    assert_eq!(decoded, b"compressed hello");
    drop(stream);
    server.stop().await;
}

#[tokio::test]
async fn falls_back_to_an_uncompressed_session() {
    let server = TestServer::start(app()).await;
    let (mut stream, _) = connect_ws(&server, false).await;
    send_frame(&mut stream, 0x81, b"plain").await;
    let (first, payload) = read_frame(&mut stream).await;
    assert_eq!(first & 0x40, 0);
    assert_eq!(payload, b"plain");
    drop(stream);
    server.stop().await;
}
