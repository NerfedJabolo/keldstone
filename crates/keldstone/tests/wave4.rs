#![allow(dead_code)]

use support::{TestServer, send};

use keldstone::{App, Ctx, NoContent, RawCtx, Response, ServerConfig, Text};

mod support;

#[cfg(feature = "multipart")]
use keldstone::multipart::{MultipartError, MultipartForm, MultipartLimits, UploadData};

mod streaming_body_tests {
    use super::*;
    use std::net::SocketAddr;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    async fn first_chunk(ctx: RawCtx<()>) -> Text<String> {
        let body = ctx
            .request
            .body_stream
            .clone()
            .expect("streaming route should have a body stream");
        let chunk = body
            .next_chunk()
            .await
            .expect("body stream error")
            .unwrap_or_default();
        Text(String::from_utf8_lossy(&chunk).into_owned())
    }

    async fn buffered(ctx: RawCtx<()>) -> Text<String> {
        Text(String::from_utf8_lossy(&ctx.request.body).into_owned())
    }

    async fn collect_body(ctx: RawCtx<()>) -> Text<String> {
        let body = ctx
            .request
            .body_stream
            .clone()
            .expect("streaming route should have a body stream");
        let bytes = body.read_to_end().await.expect("body stream error");
        Text(String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn streaming_route_answers_after_the_first_chunk() {
        let mut app = App::new(());
        app.post("/stream")
            .stream_request_body()
            .handle_raw(first_chunk)
            .unwrap();
        let server = TestServer::start_with_config(
            app,
            ServerConfig::default().with_streaming_request_bodies(),
        )
        .await;

        let response = partial_body_request(
            server.addr,
            b"POST /stream HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\nhello",
            Duration::from_secs(2),
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.ends_with("hello"), "response was {response:?}");
        server.stop().await;
    }

    #[tokio::test]
    async fn non_streaming_route_is_buffered_in_streaming_server_mode() {
        let mut app = App::new(());
        app.post("/buffered").handle_raw(buffered).unwrap();
        let server = TestServer::start_with_config(
            app,
            ServerConfig::default().with_streaming_request_bodies(),
        )
        .await;

        let response = send(server.addr, "POST", "/buffered", &[], b"buffered body").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"buffered body");
        server.stop().await;
    }

    #[tokio::test]
    async fn chunked_streaming_request_body_is_decoded() {
        let mut app = App::new(());
        app.post("/chunks")
            .stream_request_body()
            .handle_raw(collect_body)
            .unwrap();
        let server = TestServer::start_with_config(
            app,
            ServerConfig::default().with_streaming_request_bodies(),
        )
        .await;

        let response = partial_body_request(
            server.addr,
            b"POST /chunks HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n",
            Duration::from_secs(2),
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(
            response.ends_with("hello world"),
            "response was {response:?}"
        );
        server.stop().await;
    }

    #[tokio::test]
    async fn streaming_mode_body_limit_maps_to_payload_too_large() {
        let mut app = App::new(());
        app.post("/buffered").handle_raw(buffered).unwrap();
        let config = ServerConfig {
            limits: keldstone::Limits {
                max_body_bytes: 3,
                ..keldstone::Limits::default()
            },
            ..ServerConfig::default()
        }
        .with_streaming_request_bodies();
        let server = TestServer::start_with_config(app, config).await;

        let response = partial_body_request(
            server.addr,
            b"POST /buffered HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nfour\r\n0\r\n\r\n",
            Duration::from_secs(2),
        )
        .await;
        assert!(
            response.starts_with("HTTP/1.1 413"),
            "response was {response:?}"
        );
        server.stop().await;
    }

    async fn partial_body_request(addr: SocketAddr, request: &[u8], wait: Duration) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request).await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(wait, stream.read_to_end(&mut response))
            .await
            .expect("streaming response timed out")
            .expect("streaming response read failed");
        String::from_utf8_lossy(&response).into_owned()
    }
}

#[cfg(feature = "multipart")]
mod multipart_tests {
    use super::*;
    use std::path::Path;

    use tokio::io::AsyncReadExt;

    async fn upload(ctx: RawCtx<()>) -> Result<Text<String>, MultipartError> {
        let form = MultipartForm::from_request(
            &ctx.request,
            MultipartLimits::default().memory_threshold(32),
        )
        .await?;
        let file = form.file("file").ok_or(MultipartError::Malformed)?;
        let mut bytes = Vec::new();
        let mut reader = file.open().await.map_err(MultipartError::Io)?;
        reader
            .read_to_end(&mut bytes)
            .await
            .map_err(MultipartError::Io)?;
        let spilled = matches!(file.data(), UploadData::File { .. });
        let path = file
            .path()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let note = form.text("note").unwrap_or("none");
        Ok(Text(format!(
            "note={note};file={};len={};spilled={spilled};path={path}",
            file.file_name().unwrap_or("none"),
            bytes.len()
        )))
    }

    async fn upload_too_large(ctx: RawCtx<()>) -> Result<Text<String>, MultipartError> {
        MultipartForm::from_request(&ctx.request, MultipartLimits::default().max_total_bytes(8))
            .await?;
        Ok(Text(String::from("unexpected")))
    }

    #[tokio::test]
    async fn multipart_spools_large_files_and_cleans_up_temp_files() {
        let mut app = App::new(());
        app.post("/upload")
            .stream_request_body()
            .handle_raw(upload)
            .unwrap();
        let server = TestServer::start_with_config(
            app,
            ServerConfig::default().with_streaming_request_bodies(),
        )
        .await;

        let (boundary, body) = multipart_body(128);
        let content_type = format!("multipart/form-data; boundary={boundary}");
        let response = send(
            server.addr,
            "POST",
            "/upload",
            &[("Content-Type", &content_type)],
            &body,
        )
        .await;
        assert_eq!(response.status, 200);
        let text = String::from_utf8(response.body).unwrap();
        assert!(text.contains("note=hello"));
        assert!(text.contains("file=a.txt"));
        assert!(text.contains("len=128"));
        assert!(text.contains("spilled=true"));
        let path = text.split("path=").nth(1).unwrap();
        assert!(!path.is_empty());
        assert!(!Path::new(path).exists(), "temp upload was not removed");
        server.stop().await;
    }

    #[tokio::test]
    async fn multipart_works_from_a_buffered_request() {
        let mut app = App::new(());
        app.post("/upload")
            .stream_request_body()
            .handle_raw(upload)
            .unwrap();
        let server = TestServer::start(app).await;

        let (boundary, body) = multipart_body(16);
        let content_type = format!("multipart/form-data; boundary={boundary}");
        let response = send(
            server.addr,
            "POST",
            "/upload",
            &[("Content-Type", &content_type)],
            &body,
        )
        .await;
        assert_eq!(response.status, 200);
        let text = String::from_utf8(response.body).unwrap();
        assert!(text.contains("len=16"));
        assert!(text.contains("spilled=false"));
        server.stop().await;
    }

    #[tokio::test]
    async fn multipart_limit_returns_problem_response() {
        let mut app = App::new(());
        app.post("/upload")
            .stream_request_body()
            .handle_raw(upload_too_large)
            .unwrap();
        let server = TestServer::start_with_config(
            app,
            ServerConfig::default().with_streaming_request_bodies(),
        )
        .await;

        let (boundary, body) = multipart_body(32);
        let content_type = format!("multipart/form-data; boundary={boundary}");
        let response = send(
            server.addr,
            "POST",
            "/upload",
            &[("Content-Type", &content_type)],
            &body,
        )
        .await;
        assert_eq!(response.status, 413);
        server.stop().await;
    }

    #[tokio::test]
    async fn malformed_multipart_body_returns_bad_request() {
        let mut app = App::new(());
        app.post("/upload")
            .stream_request_body()
            .handle_raw(upload)
            .unwrap();
        let server = TestServer::start_with_config(
            app,
            ServerConfig::default().with_streaming_request_bodies(),
        )
        .await;

        let body = b"--broken\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nunterminated";
        let response = send(
            server.addr,
            "POST",
            "/upload",
            &[("Content-Type", "multipart/form-data; boundary=broken")],
            body,
        )
        .await;
        assert_eq!(response.status, 400);
        server.stop().await;
    }

    fn multipart_body(file_len: usize) -> (String, Vec<u8>) {
        let boundary = "keldstone-boundary".to_owned();
        let file = "x".repeat(file_len);
        let body = format!(
            "--{boundary}\r\n\
Content-Disposition: form-data; name=\"note\"\r\n\r\n\
hello\r\n\
--{boundary}\r\n\
Content-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n\
Content-Type: text/plain\r\n\r\n\
{file}\r\n\
--{boundary}--\r\n"
        );
        (boundary, body.into_bytes())
    }
}

mod compression_tests {
    use super::*;
    use std::io::Read;

    use bytes::Bytes;
    use flate2::read::GzDecoder;
    use futures_util::stream;
    use http::StatusCode;
    use http::header::{self, HeaderValue};
    use keldstone::{CompressionConfig, ResponseBody};

    async fn streamed(_ctx: RawCtx<()>) -> Response {
        let chunks = stream::iter(vec![
            Ok::<_, std::io::Error>(Bytes::from_static(b"hello ")),
            Ok(Bytes::from_static(b"world")),
        ]);
        Response::new(StatusCode::OK, ResponseBody::stream(chunks))
            .with_header(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))
            .with_header(header::ETAG, HeaderValue::from_static("\"stream-tag\""))
    }

    #[tokio::test]
    async fn streaming_compression_is_opt_in_and_gzip_decodable() {
        let mut app =
            App::new(()).with_compression(CompressionConfig::new().min_size(0).streaming(true));
        app.get("/stream").handle_raw(streamed).unwrap();
        let server = TestServer::start(app).await;

        let response = send(
            server.addr,
            "GET",
            "/stream",
            &[("Accept-Encoding", "gzip")],
            b"",
        )
        .await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-encoding"), Some("gzip"));
        assert!(response.header("content-length").is_none());
        assert_eq!(response.header("etag"), Some("W/\"stream-tag\""));
        let mut decoded = String::new();
        GzDecoder::new(&response.body[..])
            .read_to_string(&mut decoded)
            .unwrap();
        assert_eq!(decoded, "hello world");

        let response = send(
            server.addr,
            "GET",
            "/stream",
            &[("Accept-Encoding", "identity")],
            b"",
        )
        .await;
        assert_eq!(response.status, 200);
        assert!(response.header("content-encoding").is_none());
        assert_eq!(response.header("etag"), Some("\"stream-tag\""));
        assert_eq!(response.body, b"hello world");
        server.stop().await;
    }
}

#[cfg(feature = "websocket")]
mod websocket_tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use futures_util::{SinkExt, StreamExt};
    use keldstone::websocket::{WebSocketError, accept, accept_with_options};
    use keldstone::{
        ManagedWebSocket, Message, WebSocket, WebSocketOptions, WebSocketSessionError,
    };
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::ClientRequestBuilder;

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

    async fn managed_echo(ctx: RawCtx<()>) -> Result<Response, WebSocketError> {
        accept_with_options(
            &ctx.request,
            WebSocketOptions::new().protocols(["chat", "superchat"]),
            |mut socket: ManagedWebSocket| async move {
                while let Ok(Some(message)) = socket.recv().await {
                    if message.is_close() {
                        let _ = socket.close().await;
                        break;
                    }
                    if let Message::Text(text) = message {
                        let reply = format!("echo:{text}");
                        if socket.send(Message::Text(reply.into())).await.is_err() {
                            break;
                        }
                    }
                }
            },
        )
    }

    async fn managed_idle(ctx: RawCtx<Arc<AtomicBool>>) -> Result<Response, WebSocketError> {
        let flag = ctx.state().clone();
        accept_with_options(
            &ctx.request,
            WebSocketOptions::new()
                .idle_timeout(Duration::from_millis(100))
                .heartbeat_interval(Duration::from_millis(25)),
            move |mut socket: ManagedWebSocket| async move {
                loop {
                    match socket.recv().await {
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(WebSocketSessionError::IdleTimeout) => {
                            flag.store(true, Ordering::SeqCst);
                            break;
                        }
                        Err(_) => break,
                    }
                }
            },
        )
    }

    #[tokio::test]
    async fn websocket_upgrade_round_trips_messages() {
        let mut app = App::new(());
        app.get("/ws").handle_raw(websocket_echo).unwrap();
        let server = TestServer::start(app).await;

        let (mut client, _) = connect_async(format!("ws://{}/ws", server.addr))
            .await
            .expect("websocket connect failed");
        client
            .send(Message::Text("hello".into()))
            .await
            .expect("websocket send failed");
        let message = tokio::time::timeout(Duration::from_secs(1), client.next())
            .await
            .expect("websocket response timed out")
            .expect("websocket stream ended")
            .expect("websocket receive failed");
        assert_eq!(message, Message::Text("echo:hello".into()));
        let _ = client.close(None).await;
        server.stop().await;
    }

    #[tokio::test]
    async fn websocket_rejects_a_non_upgrade_request() {
        let mut app = App::new(());
        app.get("/ws").handle_raw(websocket_echo).unwrap();
        let server = TestServer::start(app).await;

        let response = send(server.addr, "GET", "/ws", &[], b"").await;
        assert_eq!(response.status, 400);
        server.stop().await;
    }

    #[tokio::test]
    async fn websocket_rejects_an_unsupported_version() {
        let mut app = App::new(());
        app.get("/ws").handle_raw(websocket_echo).unwrap();
        let server = TestServer::start(app).await;

        let response = send(
            server.addr,
            "GET",
            "/ws",
            &[
                ("Connection", "Upgrade"),
                ("Upgrade", "websocket"),
                ("Sec-WebSocket-Version", "8"),
                ("Sec-WebSocket-Key", "AAAAAAAAAAAAAAAAAAAAAA=="),
            ],
            b"",
        )
        .await;
        assert_eq!(response.status, 426);
        assert_eq!(response.header("sec-websocket-version"), Some("13"));
        server.stop().await;
    }

    #[tokio::test]
    async fn websocket_managed_session_selects_a_subprotocol() {
        let mut app = App::new(());
        app.get("/ws").handle_raw(managed_echo).unwrap();
        let server = TestServer::start(app).await;
        let request =
            ClientRequestBuilder::new(format!("ws://{}/ws", server.addr).parse().unwrap())
                .with_sub_protocol("superchat")
                .with_sub_protocol("chat");
        let (mut client, response) = connect_async(request)
            .await
            .expect("websocket connect failed");
        assert_eq!(
            response.headers().get("sec-websocket-protocol").unwrap(),
            "chat"
        );
        client
            .send(Message::Text("hello".into()))
            .await
            .expect("websocket send failed");
        let message = tokio::time::timeout(Duration::from_secs(1), client.next())
            .await
            .expect("websocket response timed out")
            .expect("websocket stream ended")
            .expect("websocket receive failed");
        assert_eq!(message, Message::Text("echo:hello".into()));
        let _ = client.close(None).await;
        server.stop().await;
    }

    #[tokio::test]
    async fn websocket_managed_session_times_out_when_idle() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut app = App::new(flag.clone());
        app.get("/ws").handle_raw(managed_idle).unwrap();
        let server = TestServer::start(app).await;
        let (_client, _) = connect_async(format!("ws://{}/ws", server.addr))
            .await
            .expect("websocket connect failed");
        tokio::time::timeout(Duration::from_secs(1), async {
            while !flag.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("websocket idle timeout did not fire");
        server.stop().await;
    }
}

mod cancellation_tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use bytes::Bytes;
    use futures_util::stream;
    use http::StatusCode;
    use keldstone::{CancellationToken, ResponseBody};

    async fn slow(ctx: Ctx<(), Arc<AtomicBool>>) -> NoContent {
        let token = ctx
            .extensions()
            .get::<CancellationToken>()
            .expect("request token")
            .clone();
        let flag = ctx.state().clone();
        tokio::spawn(async move {
            token.cancelled().await;
            flag.store(true, Ordering::SeqCst);
        });
        tokio::time::sleep(Duration::from_secs(5)).await;
        NoContent
    }

    async fn streaming(ctx: Ctx<(), Arc<AtomicBool>>) -> Response {
        let token = ctx
            .extensions()
            .get::<CancellationToken>()
            .expect("request token")
            .clone();
        let flag = ctx.state().clone();
        tokio::spawn(async move {
            token.cancelled().await;
            flag.store(true, Ordering::SeqCst);
        });
        Response::new(
            StatusCode::OK,
            ResponseBody::stream(stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(
                b"x",
            ))])),
        )
    }

    #[tokio::test]
    async fn handler_timeout_cancels_the_request_token() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut app = App::new(flag.clone())
            .with_cancellation()
            .with_handler_timeout(Duration::from_millis(20));
        app.get("/slow").input::<()>().handle(slow).unwrap();
        let server = TestServer::start(app).await;
        let response = send(server.addr, "GET", "/slow", &[], b"").await;
        assert_eq!(response.status, 504);
        wait_for(&flag, Duration::from_secs(1)).await;
        server.stop().await;
    }

    #[tokio::test]
    async fn finishing_a_streaming_response_cancels_background_work() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut app = App::new(flag.clone()).with_cancellation();
        app.get("/stream").input::<()>().handle(streaming).unwrap();
        let server = TestServer::start(app).await;
        let response = send(server.addr, "GET", "/stream", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"x");
        wait_for(&flag, Duration::from_secs(1)).await;
        server.stop().await;
    }

    async fn wait_for(flag: &AtomicBool, limit: Duration) {
        tokio::time::timeout(limit, async {
            while !flag.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("cancellation token was not cancelled");
    }
}
