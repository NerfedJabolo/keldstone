use super::*;
use std::collections::VecDeque;
use std::io::IoSlice;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::UNIX_EPOCH;

use bytes::Bytes;
use futures_core::Stream;
use http::StatusCode;
use http::header::{HeaderName, HeaderValue};

#[derive(Default)]
struct MemoryWriter {
    bytes: Vec<u8>,
    max_write: Option<usize>,
}

impl AsyncWrite for MemoryWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let limit = self
            .max_write
            .map(|limit| limit.min(buf.len()))
            .unwrap_or(buf.len());
        self.bytes.extend_from_slice(&buf[..limit]);
        Poll::Ready(Ok(limit))
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let mut remaining = self.max_write.unwrap_or(usize::MAX);
        let mut written = 0usize;
        for buf in bufs {
            if remaining == 0 {
                break;
            }
            let take = remaining.min(buf.len());
            self.bytes.extend_from_slice(&buf[..take]);
            written += take;
            remaining -= take;
        }
        Poll::Ready(Ok(written))
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

struct ChunkStream {
    chunks: VecDeque<io::Result<Bytes>>,
}

impl ChunkStream {
    fn new(chunks: Vec<io::Result<Bytes>>) -> Self {
        Self {
            chunks: chunks.into(),
        }
    }
}

impl Stream for ChunkStream {
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.chunks.pop_front())
    }
}

fn stream_chunks(chunks: &[&'static [u8]]) -> ResponseBody {
    ResponseBody::stream(ChunkStream::new(
        chunks
            .iter()
            .map(|chunk| Ok(Bytes::from_static(chunk)))
            .collect(),
    ))
}

fn context() -> WriteContext {
    WriteContext {
        is_head: false,
        version: Version::Http11,
        request_close: false,
        force_close: false,
        allow_upgrade: false,
    }
}

async fn write(response: Response, context: WriteContext) -> io::Result<(Vec<u8>, bool)> {
    let mut writer = MemoryWriter::default();
    let mut scratch = Vec::new();
    let keep_alive = write_response(
        &mut writer,
        response,
        context,
        &Timeouts::default(),
        &mut scratch,
        UNIX_EPOCH,
    )
    .await?;
    Ok((writer.bytes, keep_alive))
}

async fn write_text(response: Response, context: WriteContext) -> (String, bool) {
    let (bytes, keep_alive) = write(response, context).await.unwrap();
    (String::from_utf8(bytes).unwrap(), keep_alive)
}

fn head_and_body(text: &str) -> (&str, &str) {
    text.split_once("\r\n\r\n").unwrap()
}

fn has_header(head: &str, header: &str) -> bool {
    head.split("\r\n").skip(1).any(|line| line == header)
}

#[tokio::test]
async fn h1_resp_001_status_line_keeps_the_separating_space() {
    let (text, _) = write_text(Response::empty(StatusCode::OK), context()).await;
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));

    let status = StatusCode::from_u16(599).unwrap();
    let (text, _) = write_text(Response::empty(status), context()).await;
    assert!(text.starts_with("HTTP/1.1 599 \r\n"));
}

#[tokio::test]
async fn h1_resp_002_head_and_contentless_statuses_never_send_a_body() {
    let mut head_context = context();
    head_context.is_head = true;
    let response = Response::new(StatusCode::OK, ResponseBody::full("hello"));
    let (text, _) = write_text(response, head_context).await;
    let (head, body) = head_and_body(&text);
    assert_eq!(body, "");
    assert!(has_header(head, "content-length: 5"));

    for status in [StatusCode::NO_CONTENT, StatusCode::NOT_MODIFIED] {
        let response = Response::new(status, ResponseBody::full("hidden"));
        let (text, _) = write_text(response, context()).await;
        let (head, body) = head_and_body(&text);
        assert_eq!(body, "", "status {status}");
        assert!(!head.contains("content-length:"), "status {status}");
        assert!(!head.contains("transfer-encoding:"), "status {status}");
    }

    let response = Response::new(StatusCode::RESET_CONTENT, ResponseBody::full("hidden"));
    let (text, _) = write_text(response, context()).await;
    let (head, body) = head_and_body(&text);
    assert_eq!(body, "");
    assert!(has_header(head, "content-length: 0"));

    let response = Response::new(StatusCode::NO_CONTENT, ResponseBody::full("hidden"))
        .with_header(header::CONTENT_LENGTH, HeaderValue::from_static("5"))
        .with_header(
            header::TRANSFER_ENCODING,
            HeaderValue::from_static("chunked"),
        );
    let (text, _) = write_text(response, context()).await;
    let (head, _) = head_and_body(&text);
    assert!(!head.contains("content-length:"));
    assert!(!head.contains("transfer-encoding:"));
}

#[tokio::test]
async fn h1_resp_003_fixed_and_stream_framing() {
    let (text, keep_alive) = write_text(
        Response::new(StatusCode::OK, ResponseBody::full("hello")),
        context(),
    )
    .await;
    let (head, body) = head_and_body(&text);
    assert_eq!(body, "hello");
    assert!(has_header(head, "content-length: 5"));
    assert!(!head.contains("transfer-encoding:"));
    assert!(keep_alive);

    let response = Response::new(StatusCode::OK, stream_chunks(&[b"ab", b"", b"cde"]));
    let (text, keep_alive) = write_text(response, context()).await;
    let (head, body) = head_and_body(&text);
    assert!(has_header(head, "transfer-encoding: chunked"));
    assert!(!head.contains("content-length:"));
    assert_eq!(body, "2\r\nab\r\n3\r\ncde\r\n0\r\n\r\n");
    assert!(keep_alive);

    let mut http10 = context();
    http10.version = Version::Http10;
    let response = Response::new(StatusCode::OK, stream_chunks(&[b"ab", b"cde"]));
    let (text, keep_alive) = write_text(response, http10).await;
    let (head, body) = head_and_body(&text);
    assert!(!head.contains("transfer-encoding:"));
    assert!(!head.contains("content-length:"));
    assert!(has_header(head, "connection: close"));
    assert_eq!(body, "abcde");
    assert!(!keep_alive);
}

#[tokio::test]
async fn h1_resp_004_transfer_encoding_is_never_sent_to_http10_or_204() {
    let mut http10 = context();
    http10.version = Version::Http10;
    let (text, _) = write_text(
        Response::new(StatusCode::OK, stream_chunks(&[b"abc"])),
        http10,
    )
    .await;
    assert!(!text.contains("transfer-encoding:"));

    for status in [StatusCode::NO_CONTENT, StatusCode::NOT_MODIFIED] {
        let (text, _) = write_text(Response::empty(status), context()).await;
        assert!(!text.contains("transfer-encoding:"), "status {status}");
    }
}

#[tokio::test]
async fn h1_resp_005_date_is_generated_by_the_writer() {
    let (text, _) = write_text(Response::empty(StatusCode::OK), context()).await;
    assert!(text.contains("date: Thu, 01 Jan 1970 00:00:00 GMT\r\n"));

    let response = Response::empty(StatusCode::INTERNAL_SERVER_ERROR);
    let (text, _) = write_text(response, context()).await;
    assert!(text.contains("date: Thu, 01 Jan 1970 00:00:00 GMT\r\n"));
}

#[tokio::test]
async fn h1_resp_006_engine_owned_headers_cannot_be_overridden() {
    let mut response = Response::new(StatusCode::OK, ResponseBody::full("hello"));
    response.headers_mut().append(
        HeaderName::from_static("content-type"),
        HeaderValue::from_static("text/plain"),
    );
    response
        .headers_mut()
        .append(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    response
        .headers_mut()
        .append(header::CONTENT_LENGTH, HeaderValue::from_static("999"));
    response.headers_mut().append(
        header::TRANSFER_ENCODING,
        HeaderValue::from_static("chunked"),
    );
    response.headers_mut().append(
        header::DATE,
        HeaderValue::from_static("Tue, 15 Nov 1994 08:12:31 GMT"),
    );
    response.headers_mut().append(
        HeaderName::from_static("keep-alive"),
        HeaderValue::from_static("timeout=99"),
    );
    response
        .headers_mut()
        .append(header::TRAILER, HeaderValue::from_static("x-trailer"));
    response
        .headers_mut()
        .append(header::UPGRADE, HeaderValue::from_static("websocket"));

    let (text, _) = write_text(response, context()).await;
    let (head, body) = head_and_body(&text);
    assert_eq!(body, "hello");
    assert!(has_header(head, "content-type: text/plain"));
    assert!(has_header(head, "content-length: 5"));
    assert!(has_header(head, "date: Thu, 01 Jan 1970 00:00:00 GMT"));
    assert_eq!(head.matches("content-length:").count(), 1);
    assert!(!head.contains("transfer-encoding:"));
    assert!(!head.contains("connection:"));
    assert!(!head.contains("keep-alive:"));
    assert!(!head.contains("trailer:"));
    assert!(!head.contains("upgrade:"));
    assert!(!head.contains("Tue, 15 Nov 1994"));

    assert!(HeaderValue::from_bytes(b"bad\r\nvalue").is_err());
    assert!(HeaderName::from_bytes(b"bad name").is_err());
}

#[tokio::test]
async fn h1_resp_007_close_headers_follow_the_connection_plan() {
    let mut close_requested = context();
    close_requested.request_close = true;
    let (text, keep_alive) = write_text(Response::empty(StatusCode::OK), close_requested).await;
    assert!(text.contains("connection: close\r\n"));
    assert!(!keep_alive);

    let mut http10 = context();
    http10.version = Version::Http10;
    let (text, keep_alive) = write_text(Response::empty(StatusCode::OK), http10).await;
    assert!(text.contains("connection: close\r\n"));
    assert!(!keep_alive);

    let (text, keep_alive) = write_text(Response::empty(StatusCode::NO_CONTENT), context()).await;
    assert!(!text.contains("connection: close\r\n"));
    assert!(keep_alive);

    let mut forced = context();
    forced.force_close = true;
    let (text, keep_alive) = write_text(Response::empty(StatusCode::OK), forced).await;
    assert!(text.contains("connection: close\r\n"));
    assert!(!keep_alive);
}

#[tokio::test]
async fn informational_status_is_never_a_final_response() {
    let status = StatusCode::from_u16(103).unwrap();
    let (text, _) = write_text(Response::empty(status), context()).await;
    assert!(text.starts_with("HTTP/1.1 500 "));
    assert!(!text.contains("HTTP/1.1 103"));
}

#[tokio::test]
async fn h1_resp_009_head_streams_do_not_commit_chunked_framing() {
    let mut head_context = context();
    head_context.is_head = true;
    let response = Response::new(StatusCode::OK, stream_chunks(&[b"hello"]));
    let (text, keep_alive) = write_text(response, head_context).await;
    let (head, body) = head_and_body(&text);
    assert_eq!(body, "");
    assert!(!head.contains("content-length:"));
    assert!(!head.contains("transfer-encoding:"));
    assert!(keep_alive);
}

#[tokio::test]
async fn h1_chunk_006_chunked_frames_survive_partial_writes() {
    let response = Response::new(StatusCode::OK, stream_chunks(&[b"ab", b"cde"]));
    let mut writer = MemoryWriter {
        max_write: Some(3),
        ..MemoryWriter::default()
    };
    let mut scratch = Vec::new();
    let keep_alive = write_response(
        &mut writer,
        response,
        context(),
        &Timeouts::default(),
        &mut scratch,
        UNIX_EPOCH,
    )
    .await
    .unwrap();
    let text = String::from_utf8(writer.bytes).unwrap();
    let (_, body) = head_and_body(&text);
    assert_eq!(body, "2\r\nab\r\n3\r\ncde\r\n0\r\n\r\n");
    assert!(keep_alive);
}

#[tokio::test]
async fn h1_chunk_006_fixed_bodies_survive_partial_vectored_writes() {
    let response = Response::new(StatusCode::OK, ResponseBody::full("hello world"));
    let mut writer = MemoryWriter {
        max_write: Some(4),
        ..MemoryWriter::default()
    };
    let mut scratch = Vec::new();
    write_response(
        &mut writer,
        response,
        context(),
        &Timeouts::default(),
        &mut scratch,
        UNIX_EPOCH,
    )
    .await
    .unwrap();
    let text = String::from_utf8(writer.bytes).unwrap();
    let (_, body) = head_and_body(&text);
    assert_eq!(body, "hello world");
}

#[tokio::test]
async fn stream_errors_abort_the_response() {
    let stream = ChunkStream::new(vec![
        Ok(Bytes::from_static(b"partial")),
        Err(io::Error::other("stream failed")),
    ]);
    let response = Response::new(StatusCode::OK, ResponseBody::Stream(Box::pin(stream)));
    let error = write(response, context()).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
}

#[tokio::test]
async fn h1_resp_010_sized_stream_uses_content_length_and_fixed_framing() {
    let response = Response::new(StatusCode::OK, stream_chunks(&[b"hello ", b"world"]))
        .with_content_length(11);
    let (text, keep_alive) = write_text(response, context()).await;
    let (head, body) = head_and_body(&text);
    assert!(has_header(head, "content-length: 11"));
    assert!(!head.contains("transfer-encoding:"));
    assert_eq!(body, "hello world");
    assert!(keep_alive);

    let mut head_context = context();
    head_context.is_head = true;
    let response = Response::new(StatusCode::OK, stream_chunks(&[b"hello ", b"world"]))
        .with_content_length(11);
    let (text, _) = write_text(response, head_context).await;
    let (head, body) = head_and_body(&text);
    assert!(has_header(head, "content-length: 11"));
    assert_eq!(body, "");

    let short = Response::new(StatusCode::OK, stream_chunks(&[b"short"])).with_content_length(6);
    let error = write(short, context()).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);

    let long = Response::new(StatusCode::OK, stream_chunks(&[b"too long"])).with_content_length(2);
    let error = write(long, context()).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn h1_err_002_response_fields_reject_crlf_injection() {
    for value in [
        b"ok\r\nX-Evil: 1".as_slice(),
        b"ok\nX-Evil: 1",
        b"ok\rX-Evil: 1",
        b"ok\0",
        b"ok\x7f",
    ] {
        assert!(
            HeaderValue::from_bytes(value).is_err(),
            "value {value:?} must not be representable"
        );
    }

    for name in [
        b"X-Evil\r\n".as_slice(),
        b"X-Evil\n",
        b"X Evil",
        b"Bad:Colon",
    ] {
        assert!(
            HeaderName::from_bytes(name).is_err(),
            "name {name:?} must not be representable"
        );
    }
}

#[test]
fn sensitive_header_helpers_apply_the_shared_policy() {
    let mut response = Response::empty(StatusCode::OK);
    response.apply_sensitive_headers();
    assert_eq!(
        response.headers().get(&header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    assert_eq!(response.headers().get(&header::PRAGMA).unwrap(), "no-cache");
    assert_eq!(
        response
            .headers()
            .get(&header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );

    let mut response = Response::empty(StatusCode::OK);
    response.apply_no_store_nosniff();
    assert_eq!(
        response.headers().get(&header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    assert!(response.headers().get(&header::PRAGMA).is_none());
    assert_eq!(
        response
            .headers()
            .get(&header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );
}
