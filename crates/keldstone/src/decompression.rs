//! Opt-in request `Content-Encoding` decompression.
//!
//! Decoding runs before framework body buffering so typed, raw, and streaming
//! routes all observe decoded bytes. The configured output limit is enforced
//! while decoding, before any decoded body is buffered.

use std::sync::{Arc, Mutex};

use futures_util::stream;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use keldstone_core::ProblemDetails;
use keldstone_http::{Bytes, Request, RequestBody, RequestBodyError, RequestHeaderBuffer};
use tokio::io::{AsyncBufRead, AsyncRead, AsyncReadExt};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::io::StreamReader;

use crate::middleware::ContentEncoding;
use crate::response::problem_response;

type BoxedBufRead = Box<dyn AsyncBufRead + Unpin + Send>;
type BoxedRead = Box<dyn AsyncRead + Unpin + Send>;

/// Request decompression policy.
#[derive(Debug, Clone)]
pub struct RequestDecompressionConfig {
    encodings: Vec<ContentEncoding>,
    max_body_bytes: u64,
}

impl Default for RequestDecompressionConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl RequestDecompressionConfig {
    /// Create a policy accepting every content coding compiled into this build.
    ///
    /// The default decoded-body limit is 1 MiB, matching the engine's default
    /// request-body limit. The engine's raw-body limit still applies before
    /// decompression.
    pub fn new() -> Self {
        let mut encodings = vec![ContentEncoding::Gzip, ContentEncoding::Deflate];
        if ContentEncoding::Brotli.is_available() {
            encodings.push(ContentEncoding::Brotli);
        }
        if ContentEncoding::Zstd.is_available() {
            encodings.push(ContentEncoding::Zstd);
        }
        Self {
            encodings,
            max_body_bytes: 1024 * 1024,
        }
    }

    /// Set the accepted request content codings.
    ///
    /// Unknown or uncompiled codings are rejected with 415 when requested.
    pub fn encodings<I>(mut self, encodings: I) -> Self
    where
        I: IntoIterator<Item = ContentEncoding>,
    {
        self.encodings.clear();
        for encoding in encodings {
            if !self.encodings.contains(&encoding) {
                self.encodings.push(encoding);
            }
        }
        self
    }

    /// Set the maximum decoded request-body size in bytes.
    pub fn max_body_bytes(mut self, max_body_bytes: u64) -> Self {
        self.max_body_bytes = max_body_bytes;
        self
    }

    pub(crate) fn max_body_bytes_limit(&self) -> u64 {
        self.max_body_bytes
    }

    fn accepts(&self, encoding: ContentEncoding) -> bool {
        encoding.is_available() && self.encodings.contains(&encoding)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeError {
    Unsupported,
    Multiple,
    Malformed,
    TooLarge,
}

impl DecodeError {
    pub(crate) fn into_response(self) -> keldstone_http::Response {
        let (status, title, detail) = match self {
            Self::Unsupported => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported Media Type",
                "unsupported request Content-Encoding",
            ),
            Self::Multiple => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported Media Type",
                "stacked request Content-Encoding values are not supported",
            ),
            Self::Malformed => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "request body is not valid for its Content-Encoding",
            ),
            Self::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
                "decoded request body exceeds the configured limit",
            ),
        };
        problem_response(&ProblemDetails::new(status, title).with_detail(detail))
    }
}

pub(crate) fn resolve_encoding(
    request: &Request<'_>,
    config: &RequestDecompressionConfig,
) -> Result<Option<ContentEncoding>, DecodeError> {
    let mut selected = None;
    for header in request
        .headers()
        .iter()
        .filter(|header| header.name_eq_ignore_ascii_case("content-encoding"))
    {
        let text = std::str::from_utf8(header.value).map_err(|_| DecodeError::Malformed)?;
        for token in text.split(',') {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            if token.eq_ignore_ascii_case("identity") {
                continue;
            }
            let encoding = match token {
                token if token.eq_ignore_ascii_case("gzip") => ContentEncoding::Gzip,
                token if token.eq_ignore_ascii_case("deflate") => ContentEncoding::Deflate,
                token if token.eq_ignore_ascii_case("br") => ContentEncoding::Brotli,
                token if token.eq_ignore_ascii_case("zstd") => ContentEncoding::Zstd,
                _ => return Err(DecodeError::Unsupported),
            };
            if !config.accepts(encoding) {
                return Err(DecodeError::Unsupported);
            }
            if selected.replace(encoding).is_some() {
                return Err(DecodeError::Multiple);
            }
        }
    }
    Ok(selected)
}

pub(crate) fn filtered_headers(request: &Request<'_>) -> RequestHeaderBuffer {
    let mut headers = HeaderMap::new();
    for header in request.headers().iter() {
        if header.name_eq_ignore_ascii_case("content-encoding")
            || header.name_eq_ignore_ascii_case("content-length")
        {
            continue;
        }
        let Ok(name) = HeaderName::from_bytes(header.name) else {
            continue;
        };
        let Ok(value) = HeaderValue::from_bytes(header.value) else {
            continue;
        };
        headers.append(name, value);
    }
    RequestHeaderBuffer::from_header_map(&headers)
}

pub(crate) async fn decode_buffered(
    body: &[u8],
    encoding: ContentEncoding,
    max_body_bytes: u64,
) -> Result<Vec<u8>, DecodeError> {
    let reader: BoxedBufRead = Box::new(tokio::io::BufReader::new(std::io::Cursor::new(
        body.to_vec(),
    )));
    let decoder = new_decoder(reader, encoding)?;
    read_limited(decoder, max_body_bytes).await
}

pub(crate) fn spawn_stream_decode(
    source: RequestBody,
    encoding: ContentEncoding,
    max_body_bytes: u64,
) -> (RequestBody, JoinHandle<()>) {
    let (sender, receiver) = mpsc::channel(8);
    let decoded = RequestBody::from_receiver(receiver);
    let task = tokio::spawn(pump_stream(source, encoding, max_body_bytes, sender));
    (decoded, task)
}

async fn pump_stream(
    source: RequestBody,
    encoding: ContentEncoding,
    max_body_bytes: u64,
    sender: mpsc::Sender<Result<Bytes, RequestBodyError>>,
) {
    let source_error = Arc::new(Mutex::new(None));
    let stream = {
        let source_error = Arc::clone(&source_error);
        stream::unfold(source, move |source| {
            let source_error = Arc::clone(&source_error);
            async move {
                match source.next_chunk().await {
                    Ok(Some(chunk)) => Some((Ok::<_, std::io::Error>(chunk), source)),
                    Ok(None) => None,
                    Err(error) => {
                        if let Ok(mut slot) = source_error.lock() {
                            *slot = Some(error);
                        }
                        Some((
                            Err(std::io::Error::other("request body source failed")),
                            source,
                        ))
                    }
                }
            }
        })
    };
    let reader: BoxedBufRead = Box::new(StreamReader::new(Box::pin(stream)));
    let mut decoder = match new_decoder(reader, encoding) {
        Ok(decoder) => decoder,
        Err(error) => {
            let _ = sender.send(Err(decode_to_body_error(error))).await;
            return;
        }
    };
    let mut output = [0_u8; 8192];
    let mut total = 0_u64;
    loop {
        match decoder.read(&mut output).await {
            Ok(0) => {
                let error = source_error.lock().ok().and_then(|mut slot| slot.take());
                if let Some(error) = error {
                    let _ = sender.send(Err(error)).await;
                }
                return;
            }
            Ok(read) => {
                total = total.saturating_add(read as u64);
                if total > max_body_bytes {
                    let _ = sender.send(Err(RequestBodyError::TooLarge)).await;
                    return;
                }
                if sender
                    .send(Ok(Bytes::copy_from_slice(&output[..read])))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Err(_) => {
                let error = source_error
                    .lock()
                    .ok()
                    .and_then(|mut slot| slot.take())
                    .unwrap_or(RequestBodyError::Malformed);
                let _ = sender.send(Err(error)).await;
                return;
            }
        }
    }
}

async fn read_limited(mut decoder: BoxedRead, max_body_bytes: u64) -> Result<Vec<u8>, DecodeError> {
    let mut output = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let read = decoder
            .read(&mut buffer)
            .await
            .map_err(|_| DecodeError::Malformed)?;
        if read == 0 {
            return Ok(output);
        }
        if output.len().saturating_add(read) as u64 > max_body_bytes {
            return Err(DecodeError::TooLarge);
        }
        output.extend_from_slice(&buffer[..read]);
    }
}

fn new_decoder(reader: BoxedBufRead, encoding: ContentEncoding) -> Result<BoxedRead, DecodeError> {
    match encoding {
        ContentEncoding::Gzip => Ok(Box::new(
            async_compression::tokio::bufread::GzipDecoder::new(reader),
        )),
        ContentEncoding::Deflate => Ok(Box::new(
            async_compression::tokio::bufread::ZlibDecoder::new(reader),
        )),
        ContentEncoding::Brotli => new_brotli_decoder(reader),
        ContentEncoding::Zstd => new_zstd_decoder(reader),
    }
}

#[cfg(feature = "compression-brotli")]
fn new_brotli_decoder(reader: BoxedBufRead) -> Result<BoxedRead, DecodeError> {
    // async-compression's Brotli decoder builds a strict RFC 7932 state, which
    // rejects the non-standard large-window format and therefore keeps the
    // window (and its ring buffer) at most 16 MiB. Unlike Zstandard there is no
    // smaller HTTP cap to apply here without parsing the stream header ourselves.
    Ok(Box::new(
        async_compression::tokio::bufread::BrotliDecoder::new(reader),
    ))
}

#[cfg(not(feature = "compression-brotli"))]
fn new_brotli_decoder(_reader: BoxedBufRead) -> Result<BoxedRead, DecodeError> {
    Err(DecodeError::Unsupported)
}

#[cfg(feature = "compression-zstd")]
fn new_zstd_decoder(reader: BoxedBufRead) -> Result<BoxedRead, DecodeError> {
    // `ZstdDecoder::new` accepts frames whose window can be as large as 128 MiB,
    // which a few hundred bytes of hostile input can make the decoder allocate
    // per request. The HTTP `zstd` content coding limits windows to 8 MiB
    // (RFC 9659), so reject larger frames instead of sizing memory from them.
    Ok(Box::new(
        async_compression::tokio::bufread::ZstdDecoder::new_for_http(reader),
    ))
}

#[cfg(not(feature = "compression-zstd"))]
fn new_zstd_decoder(_reader: BoxedBufRead) -> Result<BoxedRead, DecodeError> {
    Err(DecodeError::Unsupported)
}

fn decode_to_body_error(error: DecodeError) -> RequestBodyError {
    match error {
        DecodeError::TooLarge => RequestBodyError::TooLarge,
        DecodeError::Unsupported | DecodeError::Multiple | DecodeError::Malformed => {
            RequestBodyError::Malformed
        }
    }
}
