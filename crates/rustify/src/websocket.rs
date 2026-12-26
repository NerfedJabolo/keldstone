//! HTTP/1.1 WebSocket upgrades.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use http::header::{self, HeaderValue};
use http::{HeaderMap, StatusCode};
use rustify_http::{Response, Version};
use tokio::time::{Sleep, sleep};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

use crate::raw::RawRequest;
use crate::response::IntoResponse;
use crate::{ProblemDetails, Upgrade};

/// A WebSocket stream after a successful upgrade.
pub type WebSocket = tokio_tungstenite::WebSocketStream<rustify_http::UpgradedStream>;
pub use tokio_tungstenite::tungstenite::Message;
pub use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// A session-level WebSocket failure.
#[derive(Debug)]
pub enum WebSocketSessionError {
    /// No frame arrived within the configured idle timeout.
    IdleTimeout,
    /// The WebSocket transport failed.
    Transport(tokio_tungstenite::tungstenite::Error),
}

impl fmt::Display for WebSocketSessionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IdleTimeout => formatter.write_str("WebSocket idle timeout"),
            Self::Transport(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for WebSocketSessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            Self::IdleTimeout => None,
        }
    }
}

impl From<tokio_tungstenite::tungstenite::Error> for WebSocketSessionError {
    fn from(error: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::Transport(error)
    }
}

/// Options for a managed WebSocket session.
#[derive(Debug, Clone, Default)]
pub struct WebSocketOptions {
    config: Option<WebSocketConfig>,
    protocols: Vec<String>,
    idle_timeout: Option<Duration>,
    heartbeat_interval: Option<Duration>,
}

impl WebSocketOptions {
    /// Create default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply a Tungstenite frame/message configuration.
    pub fn config(mut self, config: WebSocketConfig) -> Self {
        self.config = Some(config);
        self
    }

    /// Add a preferred subprotocol. The first server protocol present in the
    /// client's offered list is selected.
    pub fn protocol(mut self, protocol: impl Into<String>) -> Self {
        self.protocols.push(protocol.into());
        self
    }

    /// Add preferred subprotocols.
    pub fn protocols<I, T>(mut self, protocols: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.protocols.extend(protocols.into_iter().map(Into::into));
        self
    }

    /// Fail `recv` if no frame arrives within `timeout`.
    pub fn idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = Some(timeout.max(Duration::from_millis(1)));
        self
    }

    /// Send a WebSocket ping when no frame has been sent or received for
    /// `interval`.
    pub fn heartbeat_interval(mut self, interval: Duration) -> Self {
        self.heartbeat_interval = Some(interval.max(Duration::from_millis(1)));
        self
    }
}

/// A managed WebSocket session with optional idle timeout and heartbeats.
///
/// Use [`ManagedWebSocket::recv`] and [`ManagedWebSocket::send`] in a loop.
/// `recv` returns Ping/Pong control frames to the caller as well as data
/// frames.
pub struct ManagedWebSocket {
    sink: SplitSink<WebSocket, Message>,
    stream: SplitStream<WebSocket>,
    idle_timeout: Option<Duration>,
    heartbeat_interval: Option<Duration>,
    last_activity: Instant,
    last_heartbeat: Instant,
}

enum SocketEvent {
    Message(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
    Idle,
    Heartbeat,
}

impl ManagedWebSocket {
    /// Receive the next frame, sending heartbeats as configured.
    pub async fn recv(&mut self) -> Result<Option<Message>, WebSocketSessionError> {
        let mut idle_timer = self
            .idle_timeout
            .map(|timeout| Box::pin(sleep(timeout.saturating_sub(self.last_activity.elapsed()))));
        let mut heartbeat_timer = self.heartbeat_interval.map(|interval| {
            Box::pin(sleep(
                interval.saturating_sub(self.last_heartbeat.elapsed()),
            ))
        });
        loop {
            let event = tokio::select! {
                item = self.stream.next() => SocketEvent::Message(item),
                _ = wait_optional(idle_timer.as_mut()) => SocketEvent::Idle,
                _ = wait_optional(heartbeat_timer.as_mut()) => SocketEvent::Heartbeat,
            };
            match event {
                SocketEvent::Message(item) => {
                    let now = Instant::now();
                    self.last_activity = now;
                    self.last_heartbeat = now;
                    return item.transpose().map_err(WebSocketSessionError::from);
                }
                SocketEvent::Idle => return Err(WebSocketSessionError::IdleTimeout),
                SocketEvent::Heartbeat => {
                    self.sink
                        .send(Message::Ping(Vec::new().into()))
                        .await
                        .map_err(WebSocketSessionError::from)?;
                    self.last_heartbeat = Instant::now();
                    heartbeat_timer = self
                        .heartbeat_interval
                        .map(|interval| Box::pin(sleep(interval)));
                }
            }
        }
    }

    /// Send one WebSocket frame.
    pub async fn send(&mut self, message: Message) -> Result<(), WebSocketSessionError> {
        self.sink
            .send(message)
            .await
            .map_err(WebSocketSessionError::from)?;
        let now = Instant::now();
        self.last_activity = now;
        self.last_heartbeat = now;
        Ok(())
    }

    /// Close the WebSocket sink.
    pub async fn close(&mut self) -> Result<(), WebSocketSessionError> {
        self.sink.close().await.map_err(WebSocketSessionError::from)
    }
}

async fn wait_optional(timer: Option<&mut Pin<Box<Sleep>>>) {
    match timer {
        Some(timer) => {
            timer.as_mut().await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// A rejected WebSocket upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSocketError {
    /// The request method was not GET.
    MethodNotAllowed,
    /// The request was not HTTP/1.1 (HTTP/2 extended CONNECT is not enabled).
    UnsupportedVersion,
    /// The WebSocket version was not 13.
    UnsupportedWebSocketVersion,
    /// The upgrade request was malformed or carried a body.
    InvalidHandshake,
}

impl fmt::Display for WebSocketError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MethodNotAllowed => formatter.write_str("WebSocket upgrade requires GET"),
            Self::UnsupportedVersion => formatter.write_str("WebSocket upgrade requires HTTP/1.1"),
            Self::UnsupportedWebSocketVersion => {
                formatter.write_str("WebSocket version 13 is required")
            }
            Self::InvalidHandshake => formatter.write_str("invalid WebSocket upgrade request"),
        }
    }
}

impl std::error::Error for WebSocketError {}

impl IntoResponse for WebSocketError {
    fn into_response(self) -> Response {
        let (status, title, detail) = match self {
            Self::MethodNotAllowed => (
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                "WebSocket upgrade requires GET",
            ),
            Self::UnsupportedVersion => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "WebSocket upgrade requires HTTP/1.1; HTTP/2 extended CONNECT is not enabled",
            ),
            Self::UnsupportedWebSocketVersion => (
                StatusCode::UPGRADE_REQUIRED,
                "Upgrade Required",
                "WebSocket version 13 is required",
            ),
            Self::InvalidHandshake => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "invalid WebSocket upgrade request",
            ),
        };
        let mut response = ProblemDetails::new(status, title)
            .with_detail(detail)
            .into_response();
        if self == Self::MethodNotAllowed {
            response
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET"));
        }
        if self == Self::UnsupportedWebSocketVersion {
            response.headers_mut().insert(
                header::HeaderName::from_static("sec-websocket-version"),
                HeaderValue::from_static("13"),
            );
        }
        response
    }
}

/// Validate a WebSocket upgrade and build the switching-protocols response.
///
/// The handler runs after the `101` response is written and receives the
/// upgraded stream. Only HTTP/1.1 (cleartext or TLS) is supported; HTTP/2
/// extended CONNECT is a later protocol extension.
pub fn accept<H, Fut>(request: &RawRequest, handler: H) -> Result<Response, WebSocketError>
where
    H: FnOnce(WebSocket) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    accept_with_config(request, None, handler)
}

/// Validate a WebSocket upgrade and build a response for a managed session.
///
/// The handler receives a [`ManagedWebSocket`] with optional idle timeout,
/// heartbeat, and subprotocol negotiation.
pub fn accept_with_options<H, Fut>(
    request: &RawRequest,
    options: WebSocketOptions,
    handler: H,
) -> Result<Response, WebSocketError>
where
    H: FnOnce(ManagedWebSocket) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let handshake = validate_handshake(request, &options.protocols)?;
    let WebSocketOptions {
        config,
        protocols: _,
        idle_timeout,
        heartbeat_interval,
    } = options;
    let upgrade = Upgrade::new(move |stream| async move {
        let socket =
            tokio_tungstenite::WebSocketStream::from_raw_socket(stream, Role::Server, config).await;
        let (sink, stream) = socket.split();
        let now = Instant::now();
        let socket = ManagedWebSocket {
            sink,
            stream,
            idle_timeout,
            heartbeat_interval,
            last_activity: now,
            last_heartbeat: now,
        };
        handler(socket).await;
    });
    switching_response(handshake, upgrade)
}

/// Like [`accept`], with an explicit WebSocket frame/message configuration.
pub fn accept_with_config<H, Fut>(
    request: &RawRequest,
    config: Option<WebSocketConfig>,
    handler: H,
) -> Result<Response, WebSocketError>
where
    H: FnOnce(WebSocket) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let handshake = validate_handshake(request, &[])?;
    let upgrade = Upgrade::new(move |stream| async move {
        let socket =
            tokio_tungstenite::WebSocketStream::from_raw_socket(stream, Role::Server, config).await;
        handler(socket).await;
    });
    switching_response(handshake, upgrade)
}

struct SelectedHandshake {
    accept: String,
    protocol: Option<String>,
}

fn validate_handshake(
    request: &RawRequest,
    protocols: &[String],
) -> Result<SelectedHandshake, WebSocketError> {
    if request.method != http::Method::GET {
        return Err(WebSocketError::MethodNotAllowed);
    }
    if request.version != Version::Http11 {
        return Err(WebSocketError::UnsupportedVersion);
    }
    if request.body_stream.is_some() || !request.body.is_empty() {
        return Err(WebSocketError::InvalidHandshake);
    }
    if !header_contains_token(&request.headers, "connection", "upgrade")
        || !header_contains_token(&request.headers, "upgrade", "websocket")
    {
        return Err(WebSocketError::InvalidHandshake);
    }
    let version = request
        .headers
        .get("sec-websocket-version")
        .and_then(|value| value.to_str().ok())
        .map(str::trim);
    if version != Some("13") {
        return Err(WebSocketError::UnsupportedWebSocketVersion);
    }
    let key = request
        .headers
        .get_all("sec-websocket-key")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>();
    if key.len() != 1 || !valid_websocket_key(key[0]) {
        return Err(WebSocketError::InvalidHandshake);
    }
    let accepted_protocol = if protocols.is_empty() {
        None
    } else {
        let requested = requested_protocols(&request.headers);
        protocols
            .iter()
            .find(|protocol| requested.iter().any(|offered| offered == *protocol))
            .cloned()
    };

    Ok(SelectedHandshake {
        accept: derive_accept_key(key[0].as_bytes()),
        protocol: accepted_protocol,
    })
}

fn switching_response(
    handshake: SelectedHandshake,
    upgrade: Upgrade,
) -> Result<Response, WebSocketError> {
    let mut response = Response::empty(StatusCode::SWITCHING_PROTOCOLS)
        .with_header(header::CONNECTION, HeaderValue::from_static("Upgrade"))
        .with_header(header::UPGRADE, HeaderValue::from_static("websocket"))
        .with_header(
            header::HeaderName::from_static("sec-websocket-accept"),
            HeaderValue::from_str(&handshake.accept)
                .map_err(|_| WebSocketError::InvalidHandshake)?,
        )
        .with_upgrade(upgrade);
    if let Some(protocol) = handshake.protocol {
        response.headers_mut().insert(
            header::HeaderName::from_static("sec-websocket-protocol"),
            HeaderValue::from_str(&protocol).map_err(|_| WebSocketError::InvalidHandshake)?,
        );
    }
    Ok(response)
}

fn header_contains_token(headers: &HeaderMap, name: &str, token: &str) -> bool {
    headers.get_all(name).iter().any(|value| {
        value.to_str().is_ok_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
    })
}

fn valid_websocket_key(value: &str) -> bool {
    STANDARD
        .decode(value.trim())
        .is_ok_and(|decoded| decoded.len() == 16)
}

fn requested_protocols(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all("sec-websocket-protocol")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}
