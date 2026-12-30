//! In-process and real-listener test helpers.
//!
//! Enable the `testing` feature to use this module. The in-process request
//! builder and response collection are shared with the production `in-process`
//! feature; test-only error and assertion types stay in this module.

use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};

use futures_util::Stream;
use http::{HeaderName, HeaderValue, Method, StatusCode};
use keldstone_clock::Clock;
use keldstone_http::{ResponseHeaders, Scheme};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[cfg(feature = "websocket")]
use futures_util::{SinkExt, StreamExt};
#[cfg(feature = "websocket")]
use http::HeaderMap;
#[cfg(feature = "websocket")]
use tokio_tungstenite::tungstenite::Message as WsMessage;
#[cfg(feature = "websocket")]
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
#[cfg(feature = "websocket")]
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::in_process::{
    InProcessClient, InProcessError, InProcessRequestBuilder, InProcessResponse,
};
use crate::{App, ServerConfig, ServerHandle};

/// A client that runs requests through the full app pipeline in-process.
pub struct TestClient<S> {
    client: InProcessClient<S>,
}

impl<S> TestClient<S> {
    /// Wrap an app for in-process testing.
    pub fn new(app: App<S>) -> Self {
        Self {
            // Test helpers historically collect streaming responses without a
            // byte budget. The production client keeps its bounded default.
            client: InProcessClient::new(app).with_max_response_body_bytes(usize::MAX),
        }
    }

    /// Enable a bounded cookie jar for this test client.
    #[must_use]
    pub fn with_cookie_jar(mut self) -> Self {
        self.client = self.client.with_cookie_jar();
        self
    }

    /// Enable a cookie jar with an explicit maximum cookie count.
    #[must_use]
    pub fn with_cookie_jar_capacity(mut self, capacity: usize) -> Self {
        self.client = self.client.with_cookie_jar_capacity(capacity);
        self
    }

    /// Use an injected clock for cookie expiry.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.client = self.client.with_clock(clock);
        self
    }

    /// Clear all cookies currently held by the cookie jar.
    pub fn clear_cookies(&self) {
        self.client.clear_cookies();
    }

    /// Start a request for an arbitrary method.
    pub fn request(&self, method: Method, target: &str) -> TestRequestBuilder<'_, S> {
        TestRequestBuilder {
            inner: self.client.request(method, target),
        }
    }

    /// Start a GET request.
    pub fn get(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::GET, target)
    }

    /// Start a POST request.
    pub fn post(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::POST, target)
    }

    /// Start a PUT request.
    pub fn put(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::PUT, target)
    }

    /// Start a PATCH request.
    pub fn patch(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::PATCH, target)
    }

    /// Start a DELETE request.
    pub fn delete(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::DELETE, target)
    }

    /// Start a HEAD request.
    pub fn head(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::HEAD, target)
    }

    /// Start an OPTIONS request.
    pub fn options(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::OPTIONS, target)
    }
}

impl<S> App<S> {
    /// Wrap this app in an in-process test client.
    pub fn test_client(self) -> TestClient<S> {
        TestClient::new(self)
    }
}

/// An in-process request builder.
pub struct TestRequestBuilder<'a, S> {
    inner: InProcessRequestBuilder<'a, S>,
}

impl<S> TestRequestBuilder<'_, S>
where
    S: Send + Sync + 'static,
{
    /// Add a request header.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.inner = self.inner.header(name, value);
        self
    }

    /// Add a bearer token Authorization header.
    pub fn bearer(mut self, token: &str) -> Self {
        self.inner = self.inner.bearer(token);
        self
    }

    /// Add one Cookie header value.
    pub fn cookie(mut self, name: &str, value: &str) -> Self {
        self.inner = self.inner.cookie(name, value);
        self
    }

    /// Set the synthetic listener scheme used for secure-cookie matching.
    pub fn scheme(mut self, scheme: Scheme) -> Self {
        self.inner = self.inner.scheme(scheme);
        self
    }

    /// Ask for a JSON response.
    pub fn accept_json(mut self) -> Self {
        self.inner = self.inner.accept_json();
        self
    }

    /// Set the request body.
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.inner = self.inner.body(body);
        self
    }

    /// Serialize a JSON request body and set the content type when absent.
    pub fn json<T: Serialize>(mut self, value: &T) -> Result<Self, serde_json::Error> {
        self.inner = self.inner.json(value)?;
        Ok(self)
    }

    /// Run the request through the app and collect the response.
    pub async fn send(self) -> Result<TestResponse, TestClientError> {
        match self.inner.send().await {
            Ok(response) => Ok(TestResponse::from_in_process(response)),
            Err(InProcessError::Request(error)) => Err(TestClientError::Request(error)),
            Err(InProcessError::Body(error)) => Err(TestClientError::Body(error)),
            Err(InProcessError::BodyTooLarge { limit }) => {
                Err(TestClientError::Body(io::Error::other(format!(
                    "in-process response body exceeded the {limit}-byte limit"
                ))))
            }
        }
    }
}

/// A collected in-process response.
#[derive(Debug)]
pub struct TestResponse {
    status: StatusCode,
    headers: ResponseHeaders,
    body: Vec<u8>,
}

impl TestResponse {
    fn from_in_process(response: InProcessResponse) -> Self {
        let status = response.status();
        let headers = response.headers().clone();
        let body = response.into_body();
        Self {
            status,
            headers,
            body,
        }
    }

    /// The final response status.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The final response headers.
    pub fn headers(&self) -> &ResponseHeaders {
        &self.headers
    }

    /// Look up one header value by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&HeaderValue> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.as_str().eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    /// Look up the first header value as a string by case-insensitive name.
    ///
    /// Returns `None` when the header is absent or its value is not valid
    /// UTF-8. Use [`TestResponse::header_values`] to inspect duplicate fields.
    pub fn header_str(&self, name: impl AsRef<str>) -> Option<&str> {
        self.header(name.as_ref())
            .and_then(|value| value.to_str().ok())
    }

    /// All header values for a case-insensitive name, in response order.
    pub fn header_values(&self, name: impl AsRef<str>) -> Vec<&HeaderValue> {
        let name = name.as_ref();
        self.headers
            .iter()
            .filter(|(header_name, _)| header_name.as_str().eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
            .collect()
    }

    /// All UTF-8 header values for a case-insensitive name, in response order.
    ///
    /// Non-UTF-8 values are skipped; use [`TestResponse::header_values`] when
    /// raw header bytes matter.
    pub fn header_strs(&self, name: impl AsRef<str>) -> Vec<&str> {
        self.header_values(name)
            .into_iter()
            .filter_map(|value| value.to_str().ok())
            .collect()
    }

    /// The response body bytes.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Decode the body as UTF-8.
    pub fn text(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.body)
    }

    /// Deserialize the body as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    /// Consume the response and return its body.
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }

    /// Assert the response status, including the body in the panic message.
    pub fn assert_status(&self, expected: StatusCode) -> &Self {
        assert_eq!(
            self.status,
            expected,
            "expected status {expected}, got {} with body: {}",
            self.status,
            String::from_utf8_lossy(&self.body)
        );
        self
    }

    /// Assert one response header value.
    pub fn assert_header(&self, name: &str, expected: &str) -> &Self {
        let actual = self
            .header(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        assert_eq!(actual, expected, "unexpected `{name}` header");
        self
    }

    /// Assert the UTF-8 response body.
    pub fn assert_text(&self, expected: &str) -> &Self {
        let actual = self.text().unwrap_or("<invalid utf-8>");
        assert_eq!(actual, expected);
        self
    }

    /// Assert a Problem Details response and return the parsed problem.
    pub fn assert_problem(&self, expected: StatusCode) -> crate::ProblemDetails {
        self.assert_status(expected);
        let problem: crate::ProblemDetails = self
            .json()
            .unwrap_or_else(|error| panic!("response is not a Problem Details body: {error}"));
        assert_eq!(problem.status(), expected);
        problem
    }
}

/// A test-client error.
#[derive(Debug)]
pub enum TestClientError {
    /// The synthetic request could not be constructed.
    Request(keldstone_http::testing::TestRequestError),
    /// A streaming response body failed.
    Body(io::Error),
}

impl fmt::Display for TestClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(error) => write!(formatter, "request error: {error}"),
            Self::Body(error) => write!(formatter, "response body error: {error}"),
        }
    }
}

impl std::error::Error for TestClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Request(error) => Some(error),
            Self::Body(error) => Some(error),
        }
    }
}

/// A real TCP-backed test server.
pub struct TestServer {
    address: SocketAddr,
    base_url: String,
    handle: Option<ServerHandle>,
    task: Option<JoinHandle<io::Result<()>>>,
}

impl TestServer {
    /// Bind and start an app on `127.0.0.1:0`.
    pub async fn start<S>(app: App<S>) -> io::Result<Self>
    where
        S: Send + Sync + 'static,
    {
        Self::start_with_config(app, ServerConfig::default()).await
    }

    /// Bind and start an app with an explicit server configuration.
    pub async fn start_with_config<S>(app: App<S>, config: ServerConfig) -> io::Result<Self>
    where
        S: Send + Sync + 'static,
    {
        let (server, handle) = app.bind("127.0.0.1:0", config).await?;
        let address = handle.local_addr();
        let task = tokio::spawn(server.serve());
        let host = match address.ip() {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{}]", ip),
        };
        let base_url = format!("http://{host}:{}", address.port());
        Ok(Self {
            address,
            base_url,
            handle: Some(handle),
            task: Some(task),
        })
    }

    /// The bound socket address.
    pub fn addr(&self) -> SocketAddr {
        self.address
    }

    /// The HTTP base URL for the bound listener.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Request graceful shutdown and wait for the server task.
    pub async fn shutdown(mut self) -> io::Result<()> {
        if let Some(handle) = self.handle.take() {
            handle.shutdown();
        }
        let Some(task) = self.task.take() else {
            return Ok(());
        };
        match task.await {
            Ok(result) => result,
            Err(error) => Err(io::Error::other(format!(
                "test server task failed: {error}"
            ))),
        }
    }
}

/// One parsed Server-Sent Events frame from a [`TestServer`] test stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestSseEvent {
    data: String,
    event: Option<String>,
    id: Option<String>,
    retry: Option<u64>,
}

impl TestSseEvent {
    /// The concatenated `data:` lines, with the final line break removed.
    pub fn data(&self) -> &str {
        &self.data
    }

    /// The `event:` field, when the frame supplied one.
    pub fn event(&self) -> Option<&str> {
        self.event.as_deref()
    }

    /// The `id:` field, when the frame supplied one.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// Alias for [`TestSseEvent::id`], matching `SseEvent::event_id`.
    pub fn event_id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// The reconnect delay in milliseconds from a valid `retry:` field.
    pub fn retry_ms(&self) -> Option<u64> {
        self.retry
    }
}

/// An error from the [`TestServer`] SSE test helper.
#[derive(Debug)]
pub enum TestSseError {
    /// The TCP connection or response read failed.
    Io(io::Error),
    /// The server returned an invalid or non-SSE HTTP response, or the
    /// request headers were invalid.
    Response(String),
    /// The HTTP body framing or SSE field encoding was invalid.
    Protocol(String),
}

impl fmt::Display for TestSseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "SSE transport error: {error}"),
            Self::Response(message) => write!(formatter, "SSE response error: {message}"),
            Self::Protocol(message) => write!(formatter, "SSE protocol error: {message}"),
        }
    }
}

impl std::error::Error for TestSseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Response(_) | Self::Protocol(_) => None,
        }
    }
}

impl From<io::Error> for TestSseError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A stream of parsed Server-Sent Events from a [`TestServer`].
///
/// The stream handles HTTP chunked framing and parses SSE frames even when
/// they span arbitrary network chunk boundaries. It is available with the
/// `testing` feature and does not require the `sse` feature; the raw wire
/// format is parsed directly without a new client dependency.
pub struct TestSseStream {
    events: mpsc::Receiver<Result<TestSseEvent, TestSseError>>,
    task: JoinHandle<()>,
}

impl fmt::Debug for TestSseStream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TestSseStream")
            .finish_non_exhaustive()
    }
}

impl TestSseStream {
    /// Read the next event, or `None` once the server ends the stream.
    ///
    /// An `Err` item is terminal: the helper stops reading after reporting a
    /// protocol or transport error.
    pub async fn next_event(&mut self) -> Option<Result<TestSseEvent, TestSseError>> {
        self.events.recv().await
    }
}

impl Stream for TestSseStream {
    type Item = Result<TestSseEvent, TestSseError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().events.poll_recv(cx)
    }
}

impl Drop for TestSseStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    /// Connect to a Server-Sent Events route on this test server.
    ///
    /// The helper sends a real HTTP/1.1 GET request with
    /// `Accept: text/event-stream`, validates the response content type, and
    /// decodes chunked or fixed-length body framing as SSE events arrive.
    /// Requires the `testing` feature.
    pub async fn connect_sse(&self, path: &str) -> Result<TestSseStream, TestSseError> {
        self.connect_sse_with_headers(path, &[]).await
    }

    /// Connect to a Server-Sent Events route with additional request headers.
    ///
    /// Headers are appended in order, so tests can supply `Last-Event-ID`,
    /// `Authorization`, `Cookie`, or other application headers. Request
    /// header names and values are validated as HTTP fields. Requires the
    /// `testing` feature.
    pub async fn connect_sse_with_headers(
        &self,
        path: &str,
        headers: &[(&str, &str)],
    ) -> Result<TestSseStream, TestSseError> {
        let target = request_path(path);
        if target
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
        {
            return Err(TestSseError::Response(
                "SSE path contains invalid request-target characters".to_owned(),
            ));
        }
        let mut stream = TcpStream::connect(self.address).await?;
        let mut request = Vec::new();
        request.extend_from_slice(
            format!(
                "GET {target} HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n",
                self.address
            )
            .as_bytes(),
        );
        for (name, value) in headers {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|error| {
                TestSseError::Response(format!("invalid SSE request header name: {error}"))
            })?;
            let value = HeaderValue::from_str(value).map_err(|error| {
                TestSseError::Response(format!("invalid SSE request header value: {error}"))
            })?;
            request.extend_from_slice(name.as_str().as_bytes());
            request.extend_from_slice(b": ");
            request.extend_from_slice(value.as_bytes());
            request.extend_from_slice(b"\r\n");
        }
        request.extend_from_slice(b"\r\n");
        stream.write_all(&request).await?;
        stream.flush().await?;

        let (head, leftover) = read_http_head(&mut stream).await?;
        let (status, response_headers) = parse_http_head(&head)?;
        if status != StatusCode::OK {
            return Err(TestSseError::Response(format!(
                "expected 200 OK for an SSE stream, got {status}"
            )));
        }
        let content_type = response_header(&response_headers, "content-type");
        let is_event_stream = content_type
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/event-stream"));
        if !is_event_stream {
            return Err(TestSseError::Response(format!(
                "expected text/event-stream, got {}",
                content_type.unwrap_or("<missing content-type>")
            )));
        }
        let framing = sse_body_framing(&response_headers)?;
        let (sender, receiver) = mpsc::channel(32);
        let task = tokio::spawn(pump_sse(stream, framing, leftover, sender));
        Ok(TestSseStream {
            events: receiver,
            task,
        })
    }
}

fn request_path(path: &str) -> String {
    if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    }
}

const MAX_RESPONSE_HEAD_BYTES: usize = 64 * 1024;

async fn read_http_head(stream: &mut TcpStream) -> Result<(Vec<u8>, Vec<u8>), TestSseError> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err(TestSseError::Response(
                "connection closed before the SSE response headers".to_owned(),
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
            let leftover = buffer.split_off(position + 4);
            buffer.truncate(position);
            return Ok((buffer, leftover));
        }
        if buffer.len() > MAX_RESPONSE_HEAD_BYTES {
            return Err(TestSseError::Response(format!(
                "SSE response headers exceeded {MAX_RESPONSE_HEAD_BYTES} bytes"
            )));
        }
    }
}

fn parse_http_head(head: &[u8]) -> Result<(StatusCode, Vec<(String, String)>), TestSseError> {
    let head = std::str::from_utf8(head)
        .map_err(|_| TestSseError::Response("SSE response headers are not UTF-8".to_owned()))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/") {
        return Err(TestSseError::Response(format!(
            "invalid SSE response status line: {status_line:?}"
        )));
    }
    let status = parts
        .next()
        .ok_or_else(|| TestSseError::Response("SSE response status is missing".to_owned()))?
        .parse::<u16>()
        .map_err(|error| TestSseError::Response(format!("invalid SSE response status: {error}")))?;
    let status = StatusCode::from_u16(status)
        .map_err(|error| TestSseError::Response(format!("invalid SSE response status: {error}")))?;
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(TestSseError::Response(format!(
                "invalid SSE response header line: {line:?}"
            )));
        };
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    Ok((status, headers))
}

fn response_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn sse_body_framing(headers: &[(String, String)]) -> Result<SseBodyFraming, TestSseError> {
    if let Some(transfer_encoding) = response_header(headers, "transfer-encoding") {
        let chunked = transfer_encoding
            .split(',')
            .any(|token| token.trim().eq_ignore_ascii_case("chunked"));
        if chunked {
            return Ok(SseBodyFraming::Chunked);
        }
    }
    if let Some(length) = response_header(headers, "content-length") {
        let length = length.trim().parse::<u64>().map_err(|error| {
            TestSseError::Response(format!("invalid SSE content-length: {error}"))
        })?;
        return Ok(SseBodyFraming::Fixed(length));
    }
    Ok(SseBodyFraming::CloseDelimited)
}

#[derive(Debug, Clone, Copy)]
enum SseBodyFraming {
    Chunked,
    Fixed(u64),
    CloseDelimited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkState {
    Size,
    Data(usize),
    DataCrlf,
    Trailers,
    Done,
}

struct SseBodyDecoder {
    framing: SseBodyFraming,
    raw: Vec<u8>,
    remaining: u64,
    chunk: ChunkState,
}

impl SseBodyDecoder {
    fn new(framing: SseBodyFraming, initial: Vec<u8>) -> Self {
        let remaining = match framing {
            SseBodyFraming::Fixed(length) => length,
            _ => 0,
        };
        Self {
            framing,
            raw: initial,
            remaining,
            chunk: ChunkState::Size,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.raw.extend_from_slice(bytes);
    }

    fn decode(&mut self, out: &mut Vec<u8>) -> Result<bool, TestSseError> {
        match self.framing {
            SseBodyFraming::Chunked => self.decode_chunked(out),
            SseBodyFraming::Fixed(_) => {
                if self.remaining == 0 {
                    return Ok(true);
                }
                let available = self
                    .raw
                    .len()
                    .min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
                out.extend_from_slice(&self.raw[..available]);
                self.raw.drain(..available);
                self.remaining -= available as u64;
                Ok(self.remaining == 0)
            }
            SseBodyFraming::CloseDelimited => {
                out.extend_from_slice(&self.raw);
                self.raw.clear();
                Ok(false)
            }
        }
    }

    fn decode_chunked(&mut self, out: &mut Vec<u8>) -> Result<bool, TestSseError> {
        loop {
            match self.chunk {
                ChunkState::Size => {
                    let Some(index) = find_bytes(&self.raw, b"\r\n") else {
                        return Ok(false);
                    };
                    let line = std::str::from_utf8(&self.raw[..index]).map_err(|_| {
                        TestSseError::Protocol("chunk size line is not UTF-8".to_owned())
                    })?;
                    let size = line.split(';').next().unwrap_or_default().trim();
                    let size = u64::from_str_radix(size, 16).map_err(|error| {
                        TestSseError::Protocol(format!("invalid chunk size {size:?}: {error}"))
                    })?;
                    self.raw.drain(..index + 2);
                    if size == 0 {
                        self.chunk = ChunkState::Trailers;
                    } else {
                        let size = usize::try_from(size).map_err(|_| {
                            TestSseError::Protocol("chunk size exceeds address space".to_owned())
                        })?;
                        self.chunk = ChunkState::Data(size);
                    }
                }
                ChunkState::Data(remaining) => {
                    if remaining == 0 {
                        self.chunk = ChunkState::DataCrlf;
                        continue;
                    }
                    if self.raw.is_empty() {
                        return Ok(false);
                    }
                    let take = remaining.min(self.raw.len());
                    out.extend_from_slice(&self.raw[..take]);
                    self.raw.drain(..take);
                    self.chunk = if take == remaining {
                        ChunkState::DataCrlf
                    } else {
                        ChunkState::Data(remaining - take)
                    };
                }
                ChunkState::DataCrlf => {
                    if self.raw.len() < 2 {
                        return Ok(false);
                    }
                    if self.raw[0] != b'\r' || self.raw[1] != b'\n' {
                        return Err(TestSseError::Protocol(
                            "chunk data is not followed by CRLF".to_owned(),
                        ));
                    }
                    self.raw.drain(..2);
                    self.chunk = ChunkState::Size;
                }
                ChunkState::Trailers => {
                    let Some(index) = find_bytes(&self.raw, b"\r\n") else {
                        return Ok(false);
                    };
                    let empty = index == 0;
                    self.raw.drain(..index + 2);
                    if empty {
                        self.chunk = ChunkState::Done;
                        return Ok(true);
                    }
                }
                ChunkState::Done => return Ok(true),
            }
        }
    }

    fn finish(&self) -> Result<(), TestSseError> {
        match self.framing {
            SseBodyFraming::Chunked => {
                if self.chunk == ChunkState::Done {
                    Ok(())
                } else {
                    Err(TestSseError::Protocol(
                        "SSE chunked body ended before the final chunk".to_owned(),
                    ))
                }
            }
            SseBodyFraming::Fixed(_) => {
                if self.remaining == 0 {
                    Ok(())
                } else {
                    Err(TestSseError::Protocol(format!(
                        "SSE body ended with {} content-length bytes missing",
                        self.remaining
                    )))
                }
            }
            SseBodyFraming::CloseDelimited => Ok(()),
        }
    }
}

async fn pump_sse(
    mut stream: TcpStream,
    framing: SseBodyFraming,
    initial: Vec<u8>,
    sender: mpsc::Sender<Result<TestSseEvent, TestSseError>>,
) {
    let mut decoder = SseBodyDecoder::new(framing, initial);
    let mut parser = SseParser::new();
    let mut decoded = Vec::new();
    let mut events = Vec::new();
    loop {
        let done = match decoder.decode(&mut decoded) {
            Ok(done) => done,
            Err(error) => {
                let _ = sender.send(Err(error)).await;
                return;
            }
        };
        if !decoded.is_empty() {
            events.clear();
            if let Err(error) = parser.feed(&decoded, &mut events) {
                let _ = sender.send(Err(error)).await;
                return;
            }
            decoded.clear();
            for event in events.drain(..) {
                if sender.send(Ok(event)).await.is_err() {
                    return;
                }
            }
        }
        if done {
            return;
        }
        let mut buffer = [0u8; 8192];
        match stream.read(&mut buffer).await {
            Ok(0) => {
                if let Err(error) = decoder.finish() {
                    let _ = sender.send(Err(error)).await;
                }
                return;
            }
            Ok(read) => decoder.push(&buffer[..read]),
            Err(error) => {
                let _ = sender.send(Err(TestSseError::Io(error))).await;
                return;
            }
        }
    }
}

struct SseParser {
    line: Vec<u8>,
    data: String,
    event: Option<String>,
    id: Option<String>,
    retry: Option<u64>,
    saw_field: bool,
    last_was_cr: bool,
    first_line: bool,
}

impl SseParser {
    fn new() -> Self {
        Self {
            line: Vec::new(),
            data: String::new(),
            event: None,
            id: None,
            retry: None,
            saw_field: false,
            last_was_cr: false,
            first_line: true,
        }
    }

    fn feed(&mut self, bytes: &[u8], out: &mut Vec<TestSseEvent>) -> Result<(), TestSseError> {
        for &byte in bytes {
            match byte {
                b'\n' => {
                    if self.last_was_cr {
                        self.last_was_cr = false;
                    } else {
                        self.finish_line(out)?;
                    }
                }
                b'\r' => {
                    self.finish_line(out)?;
                    self.last_was_cr = true;
                }
                _ => {
                    self.last_was_cr = false;
                    self.line.push(byte);
                }
            }
        }
        Ok(())
    }

    fn finish_line(&mut self, out: &mut Vec<TestSseEvent>) -> Result<(), TestSseError> {
        let mut line = String::from_utf8(std::mem::take(&mut self.line))
            .map_err(|_| TestSseError::Protocol("SSE line is not valid UTF-8".to_owned()))?;
        if self.first_line {
            self.first_line = false;
            if let Some(stripped) = line.strip_prefix('\u{feff}') {
                line = stripped.to_owned();
            }
        }
        if line.is_empty() {
            self.dispatch(out);
            return Ok(());
        }
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line.as_str(), ""),
        };
        match field {
            "data" => {
                self.saw_field = true;
                self.data.push_str(value);
                self.data.push('\n');
            }
            "event" => {
                self.saw_field = true;
                self.event = Some(value.to_owned());
            }
            "id" => {
                self.saw_field = true;
                self.id = Some(value.to_owned());
            }
            "retry" => {
                if let Ok(delay) = value.parse::<u64>() {
                    self.saw_field = true;
                    self.retry = Some(delay);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn dispatch(&mut self, out: &mut Vec<TestSseEvent>) {
        if self.saw_field {
            let data = std::mem::take(&mut self.data);
            let data = data.strip_suffix('\n').unwrap_or(&data).to_owned();
            out.push(TestSseEvent {
                data,
                event: self.event.take(),
                id: self.id.take(),
                retry: self.retry.take(),
            });
        } else {
            self.data.clear();
            self.event = None;
            self.id = None;
            self.retry = None;
        }
        self.saw_field = false;
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// An error from the [`TestServer`] WebSocket test helper.
#[cfg(feature = "websocket")]
#[derive(Debug)]
pub enum TestWebSocketError {
    /// The server rejected the WebSocket handshake with an HTTP response.
    Rejected {
        /// The HTTP status returned by the server.
        status: StatusCode,
        /// The response header fields, in wire order.
        headers: Vec<(String, String)>,
    },
    /// A request header could not be converted to an HTTP field.
    InvalidHeader(String),
    /// The WebSocket handshake or connection failed.
    Transport(tokio_tungstenite::tungstenite::Error),
    /// A JSON message could not be serialized or deserialized.
    Json(serde_json::Error),
    /// The server sent a message kind the typed helper does not return.
    UnexpectedMessage(&'static str),
}

#[cfg(feature = "websocket")]
impl fmt::Display for TestWebSocketError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected { status, .. } => {
                write!(formatter, "WebSocket handshake rejected with {status}")
            }
            Self::InvalidHeader(message) => {
                write!(formatter, "invalid WebSocket request header: {message}")
            }
            Self::Transport(error) => write!(formatter, "WebSocket transport error: {error}"),
            Self::Json(error) => write!(formatter, "WebSocket JSON error: {error}"),
            Self::UnexpectedMessage(kind) => {
                write!(formatter, "unexpected WebSocket {kind} message")
            }
        }
    }
}

#[cfg(feature = "websocket")]
impl std::error::Error for TestWebSocketError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::Rejected { .. } | Self::InvalidHeader(_) | Self::UnexpectedMessage(_) => None,
        }
    }
}

/// A typed WebSocket client connected to a [`TestServer`].
///
/// The helper performs the upgrade handshake and wraps the raw stream so tests
/// can use text/JSON messages without depending directly on
/// `tokio-tungstenite`. Requires the `testing` and `websocket` features.
#[cfg(feature = "websocket")]
pub struct TestWebSocket {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    handshake_status: StatusCode,
    handshake_headers: HeaderMap,
}

#[cfg(feature = "websocket")]
impl fmt::Debug for TestWebSocket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TestWebSocket")
            .field("handshake_status", &self.handshake_status)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "websocket")]
impl TestWebSocket {
    /// The HTTP status of the upgrade handshake (normally `101 Switching
    /// Protocols`).
    pub fn handshake_status(&self) -> StatusCode {
        self.handshake_status
    }

    /// A header from the upgrade handshake response.
    pub fn handshake_header(&self, name: &str) -> Option<&HeaderValue> {
        self.handshake_headers.get(name)
    }

    /// A header from the upgrade handshake response as a string.
    pub fn handshake_header_str(&self, name: &str) -> Option<&str> {
        self.handshake_header(name)
            .and_then(|value| value.to_str().ok())
    }

    /// Send a text message.
    pub async fn send_text(&mut self, text: impl Into<String>) -> Result<(), TestWebSocketError> {
        self.socket
            .send(WsMessage::text(text.into()))
            .await
            .map_err(TestWebSocketError::Transport)
    }

    /// Serialize and send a JSON text message.
    pub async fn send_json<T>(&mut self, value: &T) -> Result<(), TestWebSocketError>
    where
        T: Serialize,
    {
        let text = serde_json::to_string(value).map_err(TestWebSocketError::Json)?;
        self.send_text(text).await
    }

    /// Receive the next text message, or `None` when the connection closes.
    ///
    /// Ping, pong, and raw frame bookkeeping messages are skipped. A binary
    /// message is reported as [`TestWebSocketError::UnexpectedMessage`].
    pub async fn next_text(&mut self) -> Result<Option<String>, TestWebSocketError> {
        loop {
            let Some(message) = self.socket.next().await else {
                return Ok(None);
            };
            match message.map_err(TestWebSocketError::Transport)? {
                WsMessage::Text(text) => return Ok(Some(text.to_string())),
                WsMessage::Binary(_) => {
                    return Err(TestWebSocketError::UnexpectedMessage("binary"));
                }
                WsMessage::Close(_) => return Ok(None),
                WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => {}
            }
        }
    }

    /// Receive and deserialize the next JSON text message.
    pub async fn next_json<T>(&mut self) -> Result<Option<T>, TestWebSocketError>
    where
        T: DeserializeOwned,
    {
        let Some(text) = self.next_text().await? else {
            return Ok(None);
        };
        serde_json::from_str(&text)
            .map(Some)
            .map_err(TestWebSocketError::Json)
    }

    /// Send a close frame and briefly wait for the peer's close response.
    ///
    /// The wait is bounded so a handler that ignores the close frame cannot
    /// hang a test. A peer that closes the TCP connection without completing
    /// the close handshake is accepted as closed.
    pub async fn close(&mut self) -> Result<(), TestWebSocketError> {
        self.socket
            .close(None)
            .await
            .map_err(TestWebSocketError::Transport)?;
        let _ = tokio::time::timeout(std::time::Duration::from_millis(250), async {
            loop {
                match self.socket.next().await {
                    Some(Ok(WsMessage::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        })
        .await;
        Ok(())
    }

    /// Consume the wrapper and return the raw `tokio-tungstenite` stream.
    ///
    /// This is an escape hatch for frame-level testing; calling methods on the
    /// returned stream requires a direct `tokio-tungstenite` dependency plus
    /// its `SinkExt`/`StreamExt` traits.
    pub fn into_inner(self) -> WebSocketStream<MaybeTlsStream<TcpStream>> {
        self.socket
    }
}

#[cfg(feature = "websocket")]
impl TestServer {
    /// Open a WebSocket connection to this test server.
    ///
    /// `path` is appended to the server's `ws://` address and may include a
    /// query string. The helper performs the HTTP/1.1 upgrade handshake plus
    /// the WebSocket handshake, so tests do not need to depend directly on
    /// `tokio-tungstenite` or hand-build upgrade headers. Requires the
    /// `testing` and `websocket` features.
    pub async fn connect_ws(&self, path: &str) -> Result<TestWebSocket, TestWebSocketError> {
        self.connect_ws_with_headers(path, &[]).await
    }

    /// Open a WebSocket connection with additional handshake request headers.
    ///
    /// Headers use their wire names and are appended to the upgrade request
    /// (for example `Sec-WebSocket-Protocol`, `Authorization`, or `Cookie`).
    /// Repeated names are allowed; the server decides how to interpret them.
    /// Requires the `testing` and `websocket` features.
    pub async fn connect_ws_with_headers(
        &self,
        path: &str,
        headers: &[(&str, &str)],
    ) -> Result<TestWebSocket, TestWebSocketError> {
        let url = format!("ws://{}{}", self.address, request_path(path));
        let mut request = url
            .into_client_request()
            .map_err(TestWebSocketError::Transport)?;
        for (name, value) in headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|error| TestWebSocketError::InvalidHeader(error.to_string()))?;
            let value = HeaderValue::from_str(value)
                .map_err(|error| TestWebSocketError::InvalidHeader(error.to_string()))?;
            request.headers_mut().append(name, value);
        }
        let (socket, response) = match tokio_tungstenite::connect_async(request).await {
            Ok(pair) => pair,
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                let status = response.status();
                let headers = response
                    .headers()
                    .iter()
                    .map(|(name, value)| {
                        (
                            name.as_str().to_owned(),
                            String::from_utf8_lossy(value.as_bytes()).into_owned(),
                        )
                    })
                    .collect();
                return Err(TestWebSocketError::Rejected { status, headers });
            }
            Err(error) => return Err(TestWebSocketError::Transport(error)),
        };
        let handshake_status = response.status();
        let handshake_headers = response.headers().clone();
        Ok(TestWebSocket {
            socket,
            handshake_status,
            handshake_headers,
        })
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ChunkState, SseBodyDecoder, SseBodyFraming, SseParser, TestSseError, TestSseEvent,
    };

    #[test]
    fn sse_parser_handles_chunk_boundaries_and_crlf_frames() {
        let input = concat!(
            ": keep-alive\r\n",
            "\r\n",
            "event: update\r\n",
            "id: 7\r\n",
            "data: line one\r\n",
            "data: line two\r\n",
            "retry: 1500\r\n",
            "\r\n",
            "data: second\r\n",
            "\r\n",
            "event: ping\r\n",
            "\r\n",
        );
        for chunk_size in [1, 2, 3, 5, 7, 16, input.len()] {
            let mut parser = SseParser::new();
            let mut events = Vec::new();
            for chunk in input.as_bytes().chunks(chunk_size) {
                parser.feed(chunk, &mut events).unwrap();
            }
            assert_eq!(events.len(), 3, "chunk size {chunk_size}");
            assert_eq!(events[0].data(), "line one\nline two");
            assert_eq!(events[0].event(), Some("update"));
            assert_eq!(events[0].id(), Some("7"));
            assert_eq!(events[0].event_id(), Some("7"));
            assert_eq!(events[0].retry_ms(), Some(1500));
            assert_eq!(events[1].data(), "second");
            assert_eq!(events[1].event(), None);
            assert_eq!(events[1].id(), None);
            assert_eq!(events[1].retry_ms(), None);
            assert_eq!(events[2].data(), "");
            assert_eq!(events[2].event(), Some("ping"));
        }
    }

    #[test]
    fn sse_parser_accepts_lf_and_cr_line_endings_and_leading_bom() {
        let input = "\u{feff}data: one\n\ndata: two\r\r";
        for chunk_size in [1, 2, 3, input.len()] {
            let mut parser = SseParser::new();
            let mut events = Vec::new();
            for chunk in input.as_bytes().chunks(chunk_size) {
                parser.feed(chunk, &mut events).unwrap();
            }
            assert_eq!(events.len(), 2, "chunk size {chunk_size}");
            assert_eq!(events[0].data(), "one");
            assert_eq!(events[1].data(), "two");
        }
    }

    #[test]
    fn sse_parser_ignores_comments_and_keeps_partial_frames_pending() {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        parser.feed(b": keep-alive\n\n", &mut events).unwrap();
        assert!(events.is_empty());
        parser.feed(b"data: tail", &mut events).unwrap();
        assert!(events.is_empty());
        parser.feed(b"\n", &mut events).unwrap();
        assert!(events.is_empty());
        parser.feed(b"\n", &mut events).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data(), "tail");
    }

    #[test]
    fn sse_parser_reports_invalid_utf8() {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        let error = parser.feed(b"data: \xff\n\n", &mut events).unwrap_err();
        assert!(matches!(error, TestSseError::Protocol(_)));
        assert!(events.is_empty());
    }

    #[test]
    fn chunked_decoder_handles_arbitrary_chunk_boundaries() {
        let wire = b"5;ext=yes\r\nhello\r\n6\r\n world\r\n0\r\nx-trailer: ignored\r\n\r\n";
        for chunk_size in [1, 2, 3, 5, 8, wire.len()] {
            let mut decoder = SseBodyDecoder::new(SseBodyFraming::Chunked, Vec::new());
            let mut out = Vec::new();
            for chunk in wire.chunks(chunk_size) {
                decoder.push(chunk);
                if decoder.decode(&mut out).unwrap() {
                    break;
                }
            }
            assert_eq!(out, b"hello world", "chunk size {chunk_size}");
            assert_eq!(decoder.chunk, ChunkState::Done);
            assert!(decoder.finish().is_ok());
        }
    }

    #[test]
    fn chunked_decoder_reports_truncated_bodies_and_bad_framing() {
        let mut decoder = SseBodyDecoder::new(SseBodyFraming::Chunked, b"5\r\nhel".to_vec());
        let mut out = Vec::new();
        assert!(!decoder.decode(&mut out).unwrap());
        assert!(matches!(
            decoder.finish(),
            Err(TestSseError::Protocol(message)) if message.contains("final chunk")
        ));

        let mut decoder = SseBodyDecoder::new(SseBodyFraming::Chunked, b"5\r\nhelloXX".to_vec());
        let error = decoder.decode(&mut out).unwrap_err();
        assert!(matches!(error, TestSseError::Protocol(_)));

        let mut decoder = SseBodyDecoder::new(SseBodyFraming::Fixed(5), b"hel".to_vec());
        let mut out = Vec::new();
        assert!(!decoder.decode(&mut out).unwrap());
        decoder.push(b"loextra");
        assert!(decoder.decode(&mut out).unwrap());
        assert_eq!(out, b"hello");
        assert!(decoder.finish().is_ok());

        let mut decoder = SseBodyDecoder::new(SseBodyFraming::Fixed(5), b"hel".to_vec());
        let mut out = Vec::new();
        assert!(!decoder.decode(&mut out).unwrap());
        assert!(matches!(
            decoder.finish(),
            Err(TestSseError::Protocol(message)) if message.contains("2 content-length bytes")
        ));
    }

    #[test]
    fn sse_event_accessors_expose_frame_fields() {
        let event = TestSseEvent {
            data: "payload".to_owned(),
            event: Some("update".to_owned()),
            id: Some("9".to_owned()),
            retry: Some(250),
        };
        assert_eq!(event.data(), "payload");
        assert_eq!(event.event(), Some("update"));
        assert_eq!(event.id(), Some("9"));
        assert_eq!(event.event_id(), Some("9"));
        assert_eq!(event.retry_ms(), Some(250));
    }
}
