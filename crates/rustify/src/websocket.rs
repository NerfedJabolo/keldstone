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
#[cfg(feature = "websocket-deflate")]
use soketto::base::{Header as SokettoHeader, OpCode as SokettoOpCode};
#[cfg(feature = "websocket-deflate")]
use soketto::connection::{
    Builder as SokettoBuilder, Receiver as SokettoReceiver, Sender as SokettoSender,
};
#[cfg(feature = "websocket-deflate")]
use soketto::data::ByteSlice125;
#[cfg(feature = "websocket-deflate")]
use soketto::extension::Extension as SokettoExtension;
#[cfg(feature = "websocket-deflate")]
use soketto::{BoxedError, Storage as SokettoStorage};
use tokio::time::{Sleep, sleep};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;
#[cfg(feature = "websocket-deflate")]
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt};
#[cfg(feature = "websocket-deflate")]
use ws_pmd::{
    DecompressedLimit, Encoder as PmdEncoder, EncoderConfig, PmdComposition,
    ServerConfig as PmdServerConfig, ServerHandshake as PmdServerHandshake,
};

use crate::raw::RawRequest;
use crate::response::IntoResponse;
use crate::{ProblemDetails, Upgrade};

/// A WebSocket stream after a successful upgrade.
pub type WebSocket = tokio_tungstenite::WebSocketStream<rustify_http::UpgradedStream>;
pub use tokio_tungstenite::tungstenite::Message;
pub use tokio_tungstenite::tungstenite::protocol::CloseFrame;
pub use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
pub use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

/// A session-level WebSocket failure.
#[derive(Debug)]
pub enum WebSocketSessionError {
    /// No frame arrived within the configured idle timeout.
    IdleTimeout,
    /// The WebSocket transport failed.
    Transport(tokio_tungstenite::tungstenite::Error),
    /// The compressed WebSocket transport failed.
    #[cfg(feature = "websocket-deflate")]
    Soketto(soketto::connection::Error),
    /// The compressed WebSocket received an unsupported message.
    #[cfg(feature = "websocket-deflate")]
    UnsupportedMessage,
}

impl fmt::Display for WebSocketSessionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IdleTimeout => formatter.write_str("WebSocket idle timeout"),
            Self::Transport(error) => error.fmt(formatter),
            #[cfg(feature = "websocket-deflate")]
            Self::Soketto(error) => error.fmt(formatter),
            #[cfg(feature = "websocket-deflate")]
            Self::UnsupportedMessage => formatter.write_str("unsupported WebSocket message"),
        }
    }
}

impl std::error::Error for WebSocketSessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            #[cfg(feature = "websocket-deflate")]
            Self::Soketto(error) => Some(error),
            Self::IdleTimeout => None,
            #[cfg(feature = "websocket-deflate")]
            Self::UnsupportedMessage => None,
        }
    }
}

impl From<tokio_tungstenite::tungstenite::Error> for WebSocketSessionError {
    fn from(error: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::Transport(error)
    }
}

#[cfg(feature = "websocket-deflate")]
impl From<soketto::connection::Error> for WebSocketSessionError {
    fn from(error: soketto::connection::Error) -> Self {
        Self::Soketto(error)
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

    /// Declared subprotocols in preference order.
    pub fn subprotocols(&self) -> &[String] {
        &self.protocols
    }
}

/// Options for a managed WebSocket session with optional `permessage-deflate`.
#[cfg(feature = "websocket-deflate")]
#[derive(Debug, Clone)]
pub struct DeflateWebSocketOptions {
    protocols: Vec<String>,
    idle_timeout: Option<Duration>,
    heartbeat_interval: Option<Duration>,
    max_message_size: usize,
    max_frame_size: usize,
    permessage_deflate: bool,
}

#[cfg(feature = "websocket-deflate")]
impl Default for DeflateWebSocketOptions {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "websocket-deflate")]
impl DeflateWebSocketOptions {
    /// Create options with `permessage-deflate` enabled and 16 MiB messages.
    pub fn new() -> Self {
        Self {
            protocols: Vec::new(),
            idle_timeout: None,
            heartbeat_interval: None,
            max_message_size: 16 * 1024 * 1024,
            max_frame_size: 16 * 1024 * 1024,
            permessage_deflate: true,
        }
    }

    /// Add a preferred subprotocol.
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

    /// Fail `recv` when no message arrives within `timeout`.
    pub fn idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = Some(timeout.max(Duration::from_millis(1)));
        self
    }

    /// Send a WebSocket ping while the session is idle.
    pub fn heartbeat_interval(mut self, interval: Duration) -> Self {
        self.heartbeat_interval = Some(interval.max(Duration::from_millis(1)));
        self
    }

    /// Set the maximum decompressed message size.
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.max_message_size = bytes.max(1);
        self
    }

    /// Set the maximum wire frame payload size.
    pub fn max_frame_size(mut self, bytes: usize) -> Self {
        self.max_frame_size = bytes.max(1);
        self
    }

    /// Enable or disable `permessage-deflate` negotiation.
    pub fn permessage_deflate(mut self, enabled: bool) -> Self {
        self.permessage_deflate = enabled;
        self
    }
}

/// A managed WebSocket session backed by Soketto with RFC 7692 negotiation.
#[cfg(feature = "websocket-deflate")]
pub struct DeflateWebSocket {
    sender: SokettoSender<Compat<rustify_http::UpgradedStream>>,
    receiver: SokettoReceiver<Compat<rustify_http::UpgradedStream>>,
    idle_timeout: Option<Duration>,
    heartbeat_interval: Option<Duration>,
    last_activity: Instant,
    last_heartbeat: Instant,
}

#[cfg(feature = "websocket-deflate")]
impl DeflateWebSocket {
    /// Receive the next text or binary message, sending heartbeats while idle.
    ///
    /// Control frames are handled by the protocol implementation and are not
    /// returned to the caller through this API.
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
            let mut buffer = Vec::new();
            let event = tokio::select! {
                result = self.receiver.receive_data(&mut buffer) => DeflateEvent::Data(result),
                _ = wait_optional(idle_timer.as_mut()) => DeflateEvent::Idle,
                _ = wait_optional(heartbeat_timer.as_mut()) => DeflateEvent::Heartbeat,
            };
            match event {
                DeflateEvent::Data(result) => {
                    let now = Instant::now();
                    self.last_activity = now;
                    self.last_heartbeat = now;
                    return match result {
                        Ok(soketto::Data::Text(_)) => {
                            let text = String::from_utf8(buffer)
                                .map_err(|_| WebSocketSessionError::UnsupportedMessage)?;
                            Ok(Some(Message::text(text)))
                        }
                        Ok(soketto::Data::Binary(_)) => Ok(Some(Message::binary(buffer))),
                        Err(error) => Err(WebSocketSessionError::from(error)),
                    };
                }
                DeflateEvent::Idle => return Err(WebSocketSessionError::IdleTimeout),
                DeflateEvent::Heartbeat => {
                    let payload: ByteSlice125<'_> = ByteSlice125::try_from(&[][..])
                        .map_err(|_| WebSocketSessionError::UnsupportedMessage)?;
                    self.sender.send_ping(payload).await?;
                    self.last_heartbeat = Instant::now();
                    heartbeat_timer = self
                        .heartbeat_interval
                        .map(|interval| Box::pin(sleep(interval)));
                }
            }
        }
    }

    /// Send one WebSocket message.
    pub async fn send(&mut self, message: Message) -> Result<(), WebSocketSessionError> {
        match message {
            Message::Text(text) => self.sender.send_text(text.as_str()).await?,
            Message::Binary(data) => self.sender.send_binary(&data).await?,
            Message::Ping(data) => {
                let payload: ByteSlice125<'_> = ByteSlice125::try_from(data.as_ref())
                    .map_err(|_| WebSocketSessionError::UnsupportedMessage)?;
                self.sender.send_ping(payload).await?;
            }
            Message::Pong(data) => {
                let payload: ByteSlice125<'_> = ByteSlice125::try_from(data.as_ref())
                    .map_err(|_| WebSocketSessionError::UnsupportedMessage)?;
                self.sender.send_pong(payload).await?;
            }
            Message::Close(_) => self.sender.close().await?,
            Message::Frame(_) => return Err(WebSocketSessionError::UnsupportedMessage),
        }
        let now = Instant::now();
        self.last_activity = now;
        self.last_heartbeat = now;
        Ok(())
    }

    /// Close the WebSocket session.
    pub async fn close(&mut self) -> Result<(), WebSocketSessionError> {
        self.sender.close().await?;
        Ok(())
    }
}

#[cfg(feature = "websocket-deflate")]
enum DeflateEvent {
    Data(Result<soketto::Data, soketto::connection::Error>),
    Idle,
    Heartbeat,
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

/// Validate a WebSocket upgrade for a managed compressed session.
///
/// This is the compressed-session API; [`accept_with_options`] remains the
/// Tungstenite-backed managed API. When the client does not offer a supported
/// `permessage-deflate` alternative, the session proceeds uncompressed.
#[cfg(feature = "websocket-deflate")]
pub fn accept_deflate_with_options<H, Fut>(
    request: &RawRequest,
    options: DeflateWebSocketOptions,
    handler: H,
) -> Result<Response, WebSocketError>
where
    H: FnOnce(DeflateWebSocket) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let mut handshake = validate_handshake(request, &options.protocols)?;
    let negotiation = if options.permessage_deflate {
        negotiate_deflate(&request.headers, options.max_message_size)?
    } else {
        None
    };
    handshake.extension = negotiation.as_ref().map(|(header, _)| header.clone());
    let (_, extension) = match negotiation {
        Some((header, extension)) => (Some(header), Some(extension)),
        None => (None, None),
    };
    let DeflateWebSocketOptions {
        protocols: _,
        idle_timeout,
        heartbeat_interval,
        max_message_size,
        max_frame_size,
        permessage_deflate: _,
    } = options;
    let upgrade = Upgrade::new(move |stream| async move {
        let socket = stream.compat();
        let mut builder = SokettoBuilder::new(socket, soketto::Mode::Server);
        builder.set_max_message_size(max_message_size);
        builder.set_max_frame_size(max_frame_size);
        if let Some(extension) = extension {
            builder.add_extensions([
                Box::new(extension) as Box<dyn soketto::extension::Extension + Send>
            ]);
        }
        let (sender, receiver) = builder.finish();
        let now = Instant::now();
        let socket = DeflateWebSocket {
            sender,
            receiver,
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
    accept: Option<String>,
    h2: bool,
    protocol: Option<String>,
    extension: Option<String>,
}

fn validate_handshake(
    request: &RawRequest,
    protocols: &[String],
) -> Result<SelectedHandshake, WebSocketError> {
    #[cfg(feature = "websocket-http2")]
    let h2 = request.version == Version::Http2;
    #[cfg(not(feature = "websocket-http2"))]
    let h2 = false;
    if h2 {
        if request.method != http::Method::CONNECT {
            return Err(WebSocketError::MethodNotAllowed);
        }
        if request.protocol.as_deref() != Some("websocket") {
            return Err(WebSocketError::InvalidHandshake);
        }
    } else {
        if request.method != http::Method::GET {
            return Err(WebSocketError::MethodNotAllowed);
        }
        if request.version != Version::Http11 {
            return Err(WebSocketError::UnsupportedVersion);
        }
        if !header_contains_token(&request.headers, "connection", "upgrade")
            || !header_contains_token(&request.headers, "upgrade", "websocket")
        {
            return Err(WebSocketError::InvalidHandshake);
        }
    }
    if request.body_stream.is_some() || !request.body.is_empty() {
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
    let accept = if h2 {
        None
    } else {
        let key = request
            .headers
            .get_all("sec-websocket-key")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect::<Vec<_>>();
        if key.len() != 1 || !valid_websocket_key(key[0]) {
            return Err(WebSocketError::InvalidHandshake);
        }
        Some(derive_accept_key(key[0].as_bytes()))
    };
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
        accept,
        h2,
        protocol: accepted_protocol,
        extension: None,
    })
}

fn switching_response(
    handshake: SelectedHandshake,
    upgrade: Upgrade,
) -> Result<Response, WebSocketError> {
    let mut response = Response::empty(if handshake.h2 {
        StatusCode::OK
    } else {
        StatusCode::SWITCHING_PROTOCOLS
    })
    .with_upgrade(upgrade);
    if !handshake.h2 {
        response = response
            .with_header(header::CONNECTION, HeaderValue::from_static("Upgrade"))
            .with_header(header::UPGRADE, HeaderValue::from_static("websocket"));
        if let Some(accept) = &handshake.accept {
            response.headers_mut().insert(
                header::HeaderName::from_static("sec-websocket-accept"),
                HeaderValue::from_str(accept).map_err(|_| WebSocketError::InvalidHandshake)?,
            );
        }
    }
    if let Some(protocol) = handshake.protocol {
        response.headers_mut().insert(
            header::HeaderName::from_static("sec-websocket-protocol"),
            HeaderValue::from_str(&protocol).map_err(|_| WebSocketError::InvalidHandshake)?,
        );
    }
    if let Some(extension) = handshake.extension {
        response.headers_mut().insert(
            header::HeaderName::from_static("sec-websocket-extensions"),
            HeaderValue::from_str(&extension).map_err(|_| WebSocketError::InvalidHandshake)?,
        );
    }
    Ok(response)
}

#[cfg(feature = "websocket-deflate")]
fn negotiate_deflate(
    headers: &HeaderMap,
    max_message_size: usize,
) -> Result<Option<(String, PmdExtension)>, WebSocketError> {
    let handshake = PmdServerHandshake::accept(
        PmdServerConfig::new()
            .server_no_context_takeover(true)
            .client_no_context_takeover(true),
        headers,
    )
    .map_err(|_| WebSocketError::InvalidHandshake)?;
    let Some(handshake) = handshake else {
        return Ok(None);
    };
    let value = handshake.value().clone();
    let header = value
        .to_str()
        .map_err(|_| WebSocketError::InvalidHandshake)?
        .to_owned();
    let mut response_headers = HeaderMap::new();
    response_headers.insert(
        header::HeaderName::from_static("sec-websocket-extensions"),
        value,
    );
    let negotiated = handshake
        .finish(&response_headers, PmdComposition::Compatible)
        .map_err(|_| WebSocketError::InvalidHandshake)?;
    let Some(negotiated) = negotiated else {
        return Ok(None);
    };
    let (encoder, decoder) = negotiated.into_codecs(EncoderConfig::new());
    Ok(Some((
        header,
        PmdExtension {
            encoder: Some(encoder),
            decoder,
            max_message_size,
            fragmenting: false,
            compressed_offset: 0,
            decoded: Vec::new(),
        },
    )))
}

#[cfg(feature = "websocket-deflate")]
struct PmdExtension {
    encoder: Option<PmdEncoder>,
    decoder: ws_pmd::Decoder,
    max_message_size: usize,
    fragmenting: bool,
    compressed_offset: usize,
    decoded: Vec<u8>,
}

#[cfg(feature = "websocket-deflate")]
impl fmt::Debug for PmdExtension {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PmdExtension(..)")
    }
}

#[cfg(feature = "websocket-deflate")]
impl SokettoExtension for PmdExtension {
    fn is_enabled(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "permessage-deflate"
    }

    fn params(&self) -> &[soketto::extension::Param<'_>] {
        &[]
    }

    fn reserved_bits(&self) -> (bool, bool, bool) {
        (true, false, false)
    }

    fn configure(&mut self, _params: &[soketto::extension::Param]) -> Result<(), BoxedError> {
        Ok(())
    }

    fn encode(
        &mut self,
        header: &mut SokettoHeader,
        data: &mut SokettoStorage,
    ) -> Result<(), BoxedError> {
        if data.as_ref().is_empty()
            || !matches!(header.opcode(), SokettoOpCode::Text | SokettoOpCode::Binary)
        {
            return Ok(());
        }
        let compressed = {
            let encoder = self.encoder.as_mut().ok_or_else(|| {
                Box::new(std::io::Error::other("missing deflate encoder")) as BoxedError
            })?;
            encoder
                .prepare_message(data.as_ref())
                .map_err(|error| Box::new(error) as BoxedError)?
                .commit()
        };
        *data = SokettoStorage::Owned(compressed);
        header.set_rsv1(true);
        header.set_payload_len(data.as_ref().len());
        Ok(())
    }

    fn decode(&mut self, header: &mut SokettoHeader, data: &mut Vec<u8>) -> Result<(), BoxedError> {
        if !header.is_rsv1() && !self.fragmenting {
            return Ok(());
        }
        let offset = self.compressed_offset;
        let fragmenting = self.fragmenting;
        let limit = DecompressedLimit::bytes(self.max_message_size);
        if header.is_fin() {
            let input = if fragmenting {
                &data[offset..]
            } else {
                data.as_slice()
            };
            let output = self
                .decoder
                .decompress(input, true, limit)
                .map_err(|error| Box::new(error) as BoxedError)?;
            let mut combined = if fragmenting {
                std::mem::take(&mut self.decoded)
            } else {
                Vec::new()
            };
            combined.extend_from_slice(&output);
            *data = combined;
            self.fragmenting = false;
            self.compressed_offset = 0;
            self.decoded.clear();
            header.set_rsv1(false);
            header.set_payload_len(data.len());
        } else if header.is_rsv1() {
            let output = self
                .decoder
                .decompress(data.as_slice(), false, limit)
                .map_err(|error| Box::new(error) as BoxedError)?;
            self.decoded = output;
            self.compressed_offset = data.len();
            self.fragmenting = true;
        }
        Ok(())
    }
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
