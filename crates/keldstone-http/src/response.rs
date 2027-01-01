//! Semantic responses and the HTTP/1.1 response writer.
//!
//! The engine owns response framing. Connection re-use headers,
//! `Content-Length`, `Transfer-Encoding`, `Date`, and related hop-by-hop fields
//! supplied by an application are ignored in favor of the engine's plan.

use std::fmt;
use std::future::{Future, poll_fn};
use std::io::{self, IoSlice};
use std::pin::Pin;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use futures_core::Stream;
use http::header::{self, HeaderName, HeaderValue};
use http::{HeaderMap, StatusCode};
use smallvec::SmallVec;
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::config::Timeouts;
use crate::date::format_http_date;
use crate::request::Version;
use crate::upgrade::Upgrade;

const INLINE_RESPONSE_HEADERS: usize = 8;

/// A boxed, sendable response-body stream.
pub type ResponseStream = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send + 'static>>;

/// Ordered response headers.
///
/// The small inline capacity keeps ordinary responses allocation-free. Header
/// names and values are the validated `http` types, so CR/LF injection cannot
/// be represented through this API.
#[derive(Debug, Clone, Default)]
pub struct ResponseHeaders {
    entries: SmallVec<[(HeaderName, HeaderValue); INLINE_RESPONSE_HEADERS]>,
}

impl ResponseHeaders {
    /// Create an empty header list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a header, keeping any existing field with the same name.
    pub fn append(&mut self, name: HeaderName, value: HeaderValue) {
        self.entries.push((name, value));
    }

    /// Set a header, replacing the first existing field and removing later
    /// duplicates. If the field did not exist it is appended.
    pub fn insert(&mut self, name: HeaderName, value: HeaderValue) {
        let existing = self.entries.iter().position(|(field, _)| *field == name);
        self.entries.retain(|(field, _)| *field != name);
        match existing {
            Some(index) if index <= self.entries.len() => {
                self.entries.insert(index, (name, value));
            }
            _ => self.entries.push((name, value)),
        }
    }

    /// Remove all fields with a header name.
    pub fn remove(&mut self, name: &HeaderName) {
        self.entries.retain(|(field, _)| field != name);
    }

    /// Return the first value for a header name.
    pub fn get(&self, name: &HeaderName) -> Option<&HeaderValue> {
        self.entries
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value)
    }

    /// Iterate over headers in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&HeaderName, &HeaderValue)> + '_ {
        self.entries.iter().map(|(name, value)| (name, value))
    }

    /// Number of stored fields.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no fields are stored.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Response body variants.
pub enum ResponseBody {
    /// No body octets.
    Empty,
    /// A known-length owned body.
    Full(Bytes),
    /// A body produced incrementally.
    Stream(ResponseStream),
}

impl ResponseBody {
    /// An empty body.
    pub fn empty() -> Self {
        Self::Empty
    }

    /// A fixed, known-length body.
    pub fn full(body: impl Into<Bytes>) -> Self {
        Self::Full(body.into())
    }

    /// A streaming body. Stream errors abort the response and the connection,
    /// because headers may already have been committed.
    pub fn stream(stream: impl Stream<Item = io::Result<Bytes>> + Send + 'static) -> Self {
        Self::Stream(Box::pin(stream))
    }
}

impl fmt::Debug for ResponseBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("Empty"),
            Self::Full(body) => f.debug_tuple("Full").field(&body.len()).finish(),
            Self::Stream(_) => f.write_str("Stream(..)"),
        }
    }
}

impl From<()> for ResponseBody {
    fn from(_: ()) -> Self {
        Self::Empty
    }
}

impl From<Bytes> for ResponseBody {
    fn from(body: Bytes) -> Self {
        Self::Full(body)
    }
}

impl From<Vec<u8>> for ResponseBody {
    fn from(body: Vec<u8>) -> Self {
        Self::Full(Bytes::from(body))
    }
}

impl From<&'static [u8]> for ResponseBody {
    fn from(body: &'static [u8]) -> Self {
        Self::Full(Bytes::from_static(body))
    }
}

impl From<&'static str> for ResponseBody {
    fn from(body: &'static str) -> Self {
        Self::Full(Bytes::from_static(body.as_bytes()))
    }
}

/// A semantic HTTP response.
#[derive(Debug)]
pub struct Response {
    status: StatusCode,
    headers: ResponseHeaders,
    body: ResponseBody,
    content_length: Option<u64>,
    upgrade: Option<Upgrade>,
    trailers: HeaderMap,
}

impl Response {
    /// Construct a response from a status and body.
    pub fn new(status: StatusCode, body: impl Into<ResponseBody>) -> Self {
        Self {
            status,
            headers: ResponseHeaders::new(),
            body: body.into(),
            content_length: None,
            upgrade: None,
            trailers: HeaderMap::new(),
        }
    }

    /// Construct a response with no body.
    pub fn empty(status: StatusCode) -> Self {
        Self::new(status, ())
    }

    /// Construct a response with a fixed body.
    pub fn full(status: StatusCode, body: impl Into<Bytes>) -> Self {
        Self {
            status,
            headers: ResponseHeaders::new(),
            body: ResponseBody::Full(body.into()),
            content_length: None,
            upgrade: None,
            trailers: HeaderMap::new(),
        }
    }

    /// Add a header field, replacing an existing field of the same name.
    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Apply the standard no-store, no-cache, no-sniff policy for sensitive
    /// responses such as authentication, session, SCIM, and developer UI data.
    pub fn apply_sensitive_headers(&mut self) {
        self.apply_no_store_nosniff();
        self.headers
            .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    }

    /// Apply `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`.
    pub fn apply_no_store_nosniff(&mut self) {
        self.headers
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        self.headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
    }

    /// Response status.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// Response headers.
    pub fn headers(&self) -> &ResponseHeaders {
        &self.headers
    }

    /// Mutable response headers.
    pub fn headers_mut(&mut self) -> &mut ResponseHeaders {
        &mut self.headers
    }

    /// Add a trailer field emitted after the response body.
    ///
    /// Framing, hop-by-hop, authentication, content metadata, and cookie fields
    /// are ignored when the response is written. HTTP/1.0 responses cannot carry
    /// trailers and ignore them.
    pub fn with_trailer(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.trailers.append(name, value);
        self
    }

    /// Add a set of trailer fields emitted after the response body.
    pub fn with_trailers(mut self, trailers: HeaderMap) -> Self {
        for (name, value) in trailers {
            if let Some(name) = name {
                self.trailers.append(name, value);
            }
        }
        self
    }

    /// Response trailer fields.
    pub fn trailers(&self) -> &HeaderMap {
        &self.trailers
    }

    /// Mutable response trailer fields.
    pub fn trailers_mut(&mut self) -> &mut HeaderMap {
        &mut self.trailers
    }

    /// Copy of trailers with fields that must not appear in a trailer section removed.
    #[cfg(any(feature = "http2", feature = "http3"))]
    pub(crate) fn sanitized_trailers(&self) -> HeaderMap {
        let mut trailers = HeaderMap::new();
        for (name, value) in self.trailers.iter() {
            if is_forbidden_trailer(name) {
                continue;
            }
            trailers.append(name.clone(), value.clone());
        }
        trailers
    }

    /// Response body.
    pub fn body(&self) -> &ResponseBody {
        &self.body
    }

    /// Mutable response body.
    pub fn body_mut(&mut self) -> &mut ResponseBody {
        &mut self.body
    }

    /// Declare the known length of a streaming body.
    ///
    /// This lets the HTTP/1.1 and HTTP/2 writers use `Content-Length` and
    /// fixed-length framing for a response that is still produced by a stream.
    /// The stream must yield exactly `length` bytes. Full and empty bodies
    /// derive their length from the body itself.
    pub fn with_content_length(mut self, length: u64) -> Self {
        self.content_length = Some(length);
        self
    }

    /// Remove a previously declared streaming length hint.
    pub fn clear_content_length_hint(&mut self) {
        self.content_length = None;
    }

    /// Attach an upgrade handler that takes over the connection after a `101`
    /// switching-protocols response.
    pub fn with_upgrade(mut self, upgrade: Upgrade) -> Self {
        self.upgrade = Some(upgrade);
        self
    }

    /// Remove the upgrade handler, if one was attached.
    pub fn take_upgrade(&mut self) -> Option<Upgrade> {
        self.upgrade.take()
    }

    /// Whether an upgrade handler is attached.
    pub fn has_upgrade(&self) -> bool {
        self.upgrade.is_some()
    }

    /// The declared streaming content length, if any.
    pub fn content_length_hint(&self) -> Option<u64> {
        self.content_length
    }

    /// Consume the response and return its body.
    pub fn into_body(self) -> ResponseBody {
        self.body
    }
}

/// The request context needed to frame a response.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WriteContext {
    pub(crate) is_head: bool,
    pub(crate) version: Version,
    pub(crate) request_close: bool,
    pub(crate) force_close: bool,
    pub(crate) allow_upgrade: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyMode {
    None,
    Fixed,
    FixedStream,
    Chunked,
    CloseDelimited,
}

#[derive(Debug, Clone, Copy)]
struct Plan {
    length: Option<u64>,
    mode: BodyMode,
    close: bool,
    upgrade: bool,
}

fn is_engine_managed_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "content-length"
            | "transfer-encoding"
            | "date"
            | "keep-alive"
            | "trailer"
            | "upgrade"
    )
}

fn is_forbidden_trailer(name: &HeaderName) -> bool {
    is_engine_managed_header(name)
        || matches!(
            name.as_str(),
            "host"
                | "content-encoding"
                | "content-type"
                | "content-range"
                | "authorization"
                | "proxy-authorization"
                | "cookie"
                | "set-cookie"
        )
}

fn plan_response(response: &Response, context: &WriteContext) -> Plan {
    let status = response.status();
    if status == StatusCode::SWITCHING_PROTOCOLS && context.allow_upgrade {
        return Plan {
            length: None,
            mode: BodyMode::None,
            close: false,
            upgrade: true,
        };
    }
    let is_contentless = status == StatusCode::NO_CONTENT || status == StatusCode::NOT_MODIFIED;
    let is_reset = status == StatusCode::RESET_CONTENT;
    let stream_length = response.content_length_hint();
    let has_trailers = !response.trailers.is_empty();

    let (length, mode) = if is_contentless {
        // 204 and 304 must not carry a body, Content-Length, or
        // Transfer-Encoding. 304 length metadata is omitted because no
        // selected representation is available at this layer.
        (None, BodyMode::None)
    } else if is_reset {
        // 205 forbids content; an explicit zero length keeps the connection
        // self-delimited without breaking HTTP/1.1 persistence.
        (Some(0), BodyMode::None)
    } else if context.is_head {
        // For HEAD, advertise the known GET-body length when available, but
        // never emit a body or chunked coding.
        let length = match &response.body {
            ResponseBody::Empty => Some(0),
            ResponseBody::Full(body) => Some(body.len() as u64),
            ResponseBody::Stream(_) => stream_length,
        };
        (length, BodyMode::None)
    } else if has_trailers && context.version == Version::Http11 {
        (None, BodyMode::Chunked)
    } else {
        match &response.body {
            ResponseBody::Empty => (Some(0), BodyMode::None),
            ResponseBody::Full(body) => (Some(body.len() as u64), BodyMode::Fixed),
            ResponseBody::Stream(_) if stream_length.is_some() => {
                (stream_length, BodyMode::FixedStream)
            }
            ResponseBody::Stream(_) if context.version == Version::Http11 => {
                (None, BodyMode::Chunked)
            }
            ResponseBody::Stream(_) => (None, BodyMode::CloseDelimited),
        }
    };

    let close = context.force_close
        || context.request_close
        || context.version == Version::Http10
        || mode == BodyMode::CloseDelimited;

    Plan {
        length,
        mode,
        close,
        upgrade: false,
    }
}

fn encode_head(
    out: &mut Vec<u8>,
    status: StatusCode,
    headers: &ResponseHeaders,
    plan: &Plan,
    now: SystemTime,
) {
    out.extend_from_slice(b"HTTP/1.1 ");
    let code = status.as_u16();
    out.extend_from_slice(&[
        b'0' + (code / 100 % 10) as u8,
        b'0' + (code / 10 % 10) as u8,
        b'0' + (code % 10) as u8,
    ]);
    out.push(b' ');
    if let Some(reason) = status.canonical_reason() {
        out.extend_from_slice(reason.as_bytes());
    }
    out.extend_from_slice(b"\r\n");

    for (name, value) in headers.iter() {
        if is_engine_managed_header(name)
            && !(plan.upgrade && matches!(name.as_str(), "connection" | "upgrade"))
        {
            continue;
        }
        out.extend_from_slice(name.as_str().as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }

    out.extend_from_slice(b"date: ");
    out.extend_from_slice(&format_http_date(now));
    out.extend_from_slice(b"\r\n");

    if let Some(length) = plan.length {
        out.extend_from_slice(b"content-length: ");
        append_decimal(out, length);
        out.extend_from_slice(b"\r\n");
    }
    if plan.mode == BodyMode::Chunked {
        out.extend_from_slice(b"transfer-encoding: chunked\r\n");
    }
    if plan.close {
        out.extend_from_slice(b"connection: close\r\n");
    }
    out.extend_from_slice(b"\r\n");
}

fn sanitized_trailers(trailers: &HeaderMap) -> HeaderMap {
    let mut sanitized = HeaderMap::new();
    for (name, value) in trailers.iter() {
        if is_forbidden_trailer(name) {
            continue;
        }
        sanitized.append(name.clone(), value.clone());
    }
    sanitized
}

fn append_decimal(out: &mut Vec<u8>, mut value: u64) {
    let mut buffer = [0u8; 20];
    let mut index = buffer.len();
    loop {
        index -= 1;
        buffer[index] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    out.extend_from_slice(&buffer[index..]);
}

fn append_hex_size(out: &mut Vec<u8>, mut size: usize) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut buffer = [0u8; 16];
    let mut index = buffer.len();
    loop {
        index -= 1;
        buffer[index] = HEX[size & 0xf];
        size >>= 4;
        if size == 0 {
            break;
        }
    }
    out.extend_from_slice(&buffer[index..]);
    out.extend_from_slice(b"\r\n");
}

/// Create a plain-text error response for an engine-level failure.
pub(crate) fn error_response(status: StatusCode) -> Response {
    let reason = status.canonical_reason().unwrap_or("Error");
    let mut body = Vec::with_capacity(reason.len() + 1);
    body.extend_from_slice(reason.as_bytes());
    body.push(b'\n');

    let mut headers = ResponseHeaders::new();
    headers.append(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );

    Response {
        status,
        headers,
        body: ResponseBody::Full(Bytes::from(body)),
        content_length: None,
        upgrade: None,
        trailers: HeaderMap::new(),
    }
}

fn write_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "response write timed out")
}

fn internal_error(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

async fn with_timeout<T>(
    limit: Duration,
    future: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    if limit.is_zero() {
        return Err(write_timeout());
    }
    match tokio::time::timeout(limit, future).await {
        Ok(result) => result,
        Err(_) => Err(write_timeout()),
    }
}

async fn write_vectored_all<W>(io: &mut W, parts: &mut [IoSlice<'_>]) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    let mut remaining = parts;
    while !remaining.is_empty() {
        let written = io.write_vectored(remaining).await?;
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "failed to write response",
            ));
        }
        IoSlice::advance_slices(&mut remaining, written);
    }
    Ok(())
}

/// Write one response and return whether the connection may remain open.
///
/// `force_close` is set for engine error responses and shutdown. The caller
/// must close the connection whenever the returned value is `false`.
pub(crate) async fn write_response<W>(
    io: &mut W,
    response: Response,
    context: WriteContext,
    timeouts: &Timeouts,
    scratch: &mut Vec<u8>,
    now: SystemTime,
) -> io::Result<bool>
where
    W: AsyncWrite + Unpin,
{
    // A 1xx status cannot be a final response. Never put one on the wire as
    // the result of an application handler.
    let response = if response.status().is_informational()
        && !(context.allow_upgrade && response.status() == StatusCode::SWITCHING_PROTOCOLS)
    {
        error_response(StatusCode::INTERNAL_SERVER_ERROR)
    } else {
        response
    };

    let plan = plan_response(&response, &context);
    let Response {
        status,
        headers,
        body,
        content_length: _,
        upgrade: _,
        trailers,
    } = response;

    scratch.clear();
    encode_head(scratch, status, &headers, &plan, now);

    match plan.mode {
        BodyMode::None => {
            with_timeout(timeouts.write, async {
                io.write_all(scratch).await?;
                io.flush().await
            })
            .await?;
        }
        BodyMode::Fixed => {
            let ResponseBody::Full(body) = body else {
                return Err(internal_error("fixed body plan without a fixed body"));
            };
            with_timeout(timeouts.write, async {
                let mut parts = [IoSlice::new(scratch), IoSlice::new(&body)];
                write_vectored_all(io, &mut parts).await?;
                io.flush().await
            })
            .await?;
        }
        BodyMode::FixedStream => {
            let ResponseBody::Stream(mut stream) = body else {
                return Err(internal_error(
                    "fixed-length stream body plan without a stream",
                ));
            };
            let expected = plan
                .length
                .ok_or_else(|| internal_error("fixed-length stream plan without a length"))?;
            with_timeout(timeouts.write, async {
                io.write_all(scratch).await?;
                io.flush().await
            })
            .await?;

            let mut remaining = expected;
            while let Some(item) = poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
                let chunk = item?;
                if chunk.is_empty() {
                    continue;
                }
                if chunk.len() as u64 > remaining {
                    return Err(internal_error(
                        "response stream exceeded its declared content length",
                    ));
                }
                remaining -= chunk.len() as u64;
                with_timeout(timeouts.write, async {
                    io.write_all(&chunk).await?;
                    io.flush().await
                })
                .await?;
            }
            if remaining != 0 {
                return Err(internal_error(
                    "response stream ended before its declared content length",
                ));
            }
        }
        BodyMode::Chunked => {
            with_timeout(timeouts.write, async {
                io.write_all(scratch).await?;
                io.flush().await
            })
            .await?;

            match body {
                ResponseBody::Empty => {}
                ResponseBody::Full(chunk) => {
                    if !chunk.is_empty() {
                        scratch.clear();
                        append_hex_size(scratch, chunk.len());
                        with_timeout(timeouts.write, async {
                            let mut parts = [
                                IoSlice::new(scratch),
                                IoSlice::new(&chunk),
                                IoSlice::new(b"\r\n"),
                            ];
                            write_vectored_all(io, &mut parts).await?;
                            io.flush().await
                        })
                        .await?;
                    }
                }
                ResponseBody::Stream(mut stream) => {
                    while let Some(item) = poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
                        let chunk = item?;
                        if chunk.is_empty() {
                            continue;
                        }
                        scratch.clear();
                        append_hex_size(scratch, chunk.len());
                        with_timeout(timeouts.write, async {
                            let mut parts = [
                                IoSlice::new(scratch),
                                IoSlice::new(&chunk),
                                IoSlice::new(b"\r\n"),
                            ];
                            write_vectored_all(io, &mut parts).await?;
                            io.flush().await
                        })
                        .await?;
                    }
                }
            }

            let trailers = sanitized_trailers(&trailers);
            with_timeout(timeouts.write, async {
                if trailers.is_empty() {
                    io.write_all(b"0\r\n\r\n").await?;
                } else {
                    scratch.clear();
                    scratch.extend_from_slice(b"0\r\n");
                    for (name, value) in trailers.iter() {
                        scratch.extend_from_slice(name.as_str().as_bytes());
                        scratch.extend_from_slice(b": ");
                        scratch.extend_from_slice(value.as_bytes());
                        scratch.extend_from_slice(b"\r\n");
                    }
                    scratch.extend_from_slice(b"\r\n");
                    io.write_all(scratch).await?;
                }
                io.flush().await
            })
            .await?;
        }
        BodyMode::CloseDelimited => {
            let ResponseBody::Stream(mut stream) = body else {
                return Err(internal_error("close-delimited body plan without a stream"));
            };
            with_timeout(timeouts.write, async {
                io.write_all(scratch).await?;
                io.flush().await
            })
            .await?;

            while let Some(item) = poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
                let chunk = item?;
                if chunk.is_empty() {
                    continue;
                }
                with_timeout(timeouts.write, async {
                    io.write_all(&chunk).await?;
                    io.flush().await
                })
                .await?;
            }

            with_timeout(timeouts.write, io.flush()).await?;
        }
    }

    Ok(!plan.close)
}

#[cfg(test)]
mod tests;
