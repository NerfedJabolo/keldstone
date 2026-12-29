#![cfg(feature = "http2")]

use std::time::Duration;

use bytes::Bytes;
use http::StatusCode;
use http::header::{HeaderName, HeaderValue};
use keldstone::{App, Http2Config, RawCtx, Response, ServerConfig, TransportConfig};
use tokio::net::TcpStream;
use tokio::time::timeout;

const IO_TIMEOUT: Duration = Duration::from_secs(2);

async fn echo(ctx: RawCtx<()>) -> Response {
    let request_trailer = ctx
        .request
        .trailers
        .get("x-request-trailer")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("missing");
    Response::new(
        StatusCode::OK,
        format!(
            "{}|{request_trailer}",
            String::from_utf8_lossy(&ctx.request.body)
        )
        .into_bytes(),
    )
    .with_trailer(
        HeaderName::from_static("x-response-trailer"),
        HeaderValue::from_static("from-response"),
    )
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.post("/trailers").handle_raw(echo).unwrap();
    app
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_request_and_response_trailers_round_trip() {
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
        .method("POST")
        .uri(format!("http://localhost:{}/trailers", addr.port()))
        .header("trailer", "x-request-trailer")
        .body(())
        .unwrap();
    let (response, mut send) = sender.send_request(request, false).unwrap();
    send.send_data(Bytes::from_static(b"hello"), false).unwrap();
    let mut request_trailers = http::HeaderMap::new();
    request_trailers.insert(
        HeaderName::from_static("x-request-trailer"),
        HeaderValue::from_static("from-request"),
    );
    send.send_trailers(request_trailers).unwrap();

    let response = timeout(IO_TIMEOUT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut recv = response.into_body();
    let mut body = Vec::new();
    while let Some(chunk) = recv.data().await {
        let chunk = chunk.unwrap();
        let len = chunk.len();
        body.extend_from_slice(&chunk);
        let _ = recv.flow_control().release_capacity(len);
    }
    let trailers = timeout(IO_TIMEOUT, recv.trailers())
        .await
        .unwrap()
        .unwrap()
        .expect("response trailers");
    assert_eq!(body, b"hello|from-request");
    assert_eq!(
        trailers
            .get("x-response-trailer")
            .and_then(|value| value.to_str().ok()),
        Some("from-response")
    );

    drop(sender);
    connection_task.abort();
    handle.shutdown();
    let _ = timeout(IO_TIMEOUT, server_task).await;
}
