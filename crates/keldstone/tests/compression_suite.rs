#![cfg(any(
    feature = "compression-brotli",
    feature = "compression-zstd",
    feature = "request-decompression"
))]

#[cfg(feature = "compression-brotli")]
use std::io::Read;
#[cfg(feature = "request-decompression")]
use std::io::Write;

#[cfg(feature = "request-decompression")]
use flate2::Compression as GzipLevel;
#[cfg(feature = "request-decompression")]
use flate2::write::GzEncoder;
#[cfg(any(feature = "compression-brotli", feature = "compression-zstd"))]
use http::HeaderValue;
use http::{StatusCode, header};
use keldstone::{App, RawCtx, Response};
#[cfg(any(feature = "compression-brotli", feature = "compression-zstd"))]
use keldstone::{CompressionConfig, ContentEncoding};
#[cfg(feature = "request-decompression")]
use keldstone::{DecodedContentEncoding, RequestDecompressionConfig, ServerConfig};

use support::{TestServer, send};

mod support;

#[cfg(any(feature = "compression-brotli", feature = "compression-zstd"))]
async fn large(_ctx: RawCtx<()>) -> Response {
    Response::full(StatusCode::OK, "compress me ".repeat(200).into_bytes())
        .with_header(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))
}

#[cfg(feature = "compression-brotli")]
#[tokio::test]
async fn brotli_response_round_trip() {
    let mut app = App::new(()).with_compression(
        CompressionConfig::new()
            .min_size(0)
            .encodings([ContentEncoding::Brotli]),
    );
    app.get("/large").handle_raw(large).unwrap();
    let server = TestServer::start(app).await;
    let response = send(
        server.addr,
        "GET",
        "/large",
        &[("Accept-Encoding", "br")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-encoding"), Some("br"));
    assert_eq!(response.header("vary"), Some("Accept-Encoding"));
    let mut decoded = String::new();
    brotli::Decompressor::new(response.body.as_slice(), 4096)
        .read_to_string(&mut decoded)
        .unwrap();
    assert_eq!(decoded, "compress me ".repeat(200));
    server.stop().await;
}

#[cfg(feature = "compression-zstd")]
#[tokio::test]
async fn zstd_response_round_trip() {
    let mut app = App::new(()).with_compression(
        CompressionConfig::new()
            .min_size(0)
            .encodings([ContentEncoding::Zstd]),
    );
    app.get("/large").handle_raw(large).unwrap();
    let server = TestServer::start(app).await;
    let response = send(
        server.addr,
        "GET",
        "/large",
        &[("Accept-Encoding", "zstd")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-encoding"), Some("zstd"));
    let decoded = zstd::stream::decode_all(response.body.as_slice()).unwrap();
    assert_eq!(decoded, "compress me ".repeat(200).into_bytes());
    server.stop().await;
}

#[cfg(feature = "request-decompression")]
async fn echo_body(ctx: RawCtx<()>) -> Response {
    let mut body = ctx.request.body.clone();
    body.extend_from_slice(
        if ctx.request.headers.contains_key(header::CONTENT_ENCODING) {
            b":encoding-present"
        } else {
            b":encoding-removed"
        },
    );
    body.extend_from_slice(
        if ctx.extensions().get::<DecodedContentEncoding>().is_some() {
            b":marker-present"
        } else {
            b":marker-missing"
        },
    );
    Response::full(StatusCode::OK, body)
}

#[cfg(feature = "request-decompression")]
async fn stream_body(ctx: RawCtx<()>) -> Response {
    let body = ctx
        .request
        .body_stream
        .clone()
        .expect("streaming route should have a body stream");
    match body.read_to_end().await {
        Ok(body) => Response::full(StatusCode::OK, body),
        Err(_) => Response::full(StatusCode::BAD_REQUEST, Vec::new()),
    }
}

#[cfg(feature = "request-decompression")]
fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), GzipLevel::new(6));
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[cfg(all(feature = "request-decompression", feature = "compression-zstd"))]
fn zstd_frame_with_window(window_log: u32, data: &[u8]) -> Vec<u8> {
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
    encoder
        .set_parameter(zstd::zstd_safe::CParameter::WindowLog(window_log))
        .unwrap();
    // Without a pledged source size zstd cannot shrink the declared window to
    // fit the payload, so a small body can still claim a very large window.
    encoder.include_contentsize(false).unwrap();
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[cfg(feature = "request-decompression")]
#[tokio::test]
async fn buffered_request_gzip_is_decoded_and_headers_replaced() {
    let mut app = App::new(()).with_request_decompression(RequestDecompressionConfig::new());
    app.post("/echo").handle_raw(echo_body).unwrap();
    let server = TestServer::start(app).await;
    let response = send(
        server.addr,
        "POST",
        "/echo",
        &[("Content-Encoding", "gzip"), ("Content-Type", "text/plain")],
        &gzip(b"hello request"),
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.body,
        b"hello request:encoding-removed:marker-present"
    );
    server.stop().await;
}

#[cfg(feature = "request-decompression")]
#[tokio::test]
async fn streaming_request_gzip_is_decoded() {
    let mut app = App::new(()).with_request_decompression(RequestDecompressionConfig::new());
    app.post("/stream")
        .stream_request_body()
        .handle_raw(stream_body)
        .unwrap();
    let server =
        TestServer::start_with_config(app, ServerConfig::default().with_streaming_request_bodies())
            .await;
    let response = send(
        server.addr,
        "POST",
        "/stream",
        &[("Content-Encoding", "gzip")],
        &gzip(b"streamed request"),
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"streamed request");
    server.stop().await;
}

#[cfg(feature = "request-decompression")]
#[tokio::test]
async fn request_decompression_rejects_unknown_and_oversized_bodies() {
    let mut app = App::new(())
        .with_request_decompression(RequestDecompressionConfig::new().max_body_bytes(3));
    app.post("/echo").handle_raw(echo_body).unwrap();
    let server = TestServer::start(app).await;

    let response = send(
        server.addr,
        "POST",
        "/echo",
        &[("Content-Encoding", "identity, identity")],
        b"ok",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"ok:encoding-present:marker-missing");

    let response = send(
        server.addr,
        "POST",
        "/echo",
        &[("Content-Encoding", "snappy")],
        b"not compressed",
    )
    .await;
    assert_eq!(response.status, 415);

    let response = send(
        server.addr,
        "POST",
        "/echo",
        &[("Content-Encoding", "gzip")],
        &gzip(b"too long"),
    )
    .await;
    assert_eq!(response.status, 413);
    server.stop().await;
}

#[cfg(all(feature = "request-decompression", feature = "compression-zstd"))]
#[tokio::test]
async fn request_decompression_bounds_zstd_windows_and_still_stops_bombs() {
    let mut app = App::new(())
        .with_request_decompression(RequestDecompressionConfig::new().max_body_bytes(1024));
    app.post("/echo").handle_raw(echo_body).unwrap();
    let server = TestServer::start(app).await;

    // A tiny frame that declares a 128 MiB window is rejected rather than
    // sizing the decoder from attacker-controlled input.
    let frame = zstd_frame_with_window(27, b"small body");
    let response = send(
        server.addr,
        "POST",
        "/echo",
        &[("Content-Encoding", "zstd")],
        &frame,
    )
    .await;
    assert_eq!(response.status, 400);

    // The 8 MiB window allowed for the HTTP content coding still decodes.
    let frame = zstd_frame_with_window(23, b"small body");
    let response = send(
        server.addr,
        "POST",
        "/echo",
        &[("Content-Encoding", "zstd")],
        &frame,
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"small body:encoding-removed:marker-present");

    // Output limits are still enforced while decoding a small compressed bomb.
    let frame = zstd_frame_with_window(20, &[b'a'; 100 * 1024]);
    let response = send(
        server.addr,
        "POST",
        "/echo",
        &[("Content-Encoding", "zstd")],
        &frame,
    )
    .await;
    assert_eq!(response.status, 413);
    server.stop().await;
}
