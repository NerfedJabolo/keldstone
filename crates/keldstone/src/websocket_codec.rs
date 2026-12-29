//! Typed WebSocket message codecs.
//!
//! This module is available with the optional `websocket-binary` feature. The
//! original JSON `.messages()` route builder stays the default typed API; codec
//! routes opt into [`WebSocketCodec`] explicitly, which makes binary codecs such
//! as [`MessagePackCodec`] possible without changing existing routes.
//!
//! Codecs bound both encoded and decoded messages by
//! [`WebSocketCodec::max_message_bytes`] and return
//! [`WebSocketCodecError`] instead of panicking. Raw byte payloads can be sent
//! and received through the codec-aware session methods; codecs may override
//! the bounded pass-through [`WebSocketCodec::encode_raw`] and
//! [`WebSocketCodec::decode_raw`] hooks when the wire representation is not the
//! plain payload.
//!
//! ```
//! use keldstone::{App, MessagePackCodec, WebSocketCodecSession};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Deserialize, keldstone::JsonSchema)]
//! struct ClientMessage {
//!     text: String,
//! }
//!
//! #[derive(Serialize, keldstone::JsonSchema)]
//! struct ServerMessage {
//!     text: String,
//! }
//!
//! async fn echo(
//!     mut session: WebSocketCodecSession<(), (), ClientMessage, ServerMessage, MessagePackCodec>,
//! ) {
//!     while let Ok(Some(message)) = session.recv().await {
//!         if session
//!             .send(ServerMessage { text: message.text })
//!             .await
//!             .is_err()
//!         {
//!             break;
//!         }
//!     }
//! }
//!
//! # fn register(app: &mut App<()>) -> Result<(), keldstone::RouteError> {
//! app.websocket("/events")
//!     .codec(MessagePackCodec::new().max_message_size(64 * 1024))
//!     .messages::<ClientMessage, ServerMessage>()
//!     .handle(echo)?;
//! # Ok(())
//! # }
//! ```

use std::fmt;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::catalog::{WebSocketCodecInfo, WebSocketFrameKind};
use crate::websocket::WebSocketSessionError;

/// Default maximum size of one encoded or decoded WebSocket message.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 1024 * 1024;

const MAX_MESSAGEPACK_DEPTH: usize = 64;

/// A safe codec or codec-session failure.
#[derive(Debug)]
pub enum WebSocketCodecError {
    /// Transport-level session failure.
    Transport(WebSocketSessionError),
    /// A message could not be encoded.
    Encode {
        /// Codec identifier.
        codec: &'static str,
        /// Safe failure reason without message contents.
        message: String,
    },
    /// A received payload could not be decoded.
    Decode {
        /// Codec identifier.
        codec: &'static str,
        /// Safe failure reason without payload contents.
        message: String,
    },
    /// A message exceeded the codec's configured size limit.
    MessageTooLarge {
        /// Codec identifier.
        codec: &'static str,
        /// Configured limit in bytes.
        limit: usize,
        /// Actual encoded or received size in bytes.
        actual: usize,
    },
    /// The peer used a data frame kind that the codec does not accept.
    UnexpectedFrame {
        /// Codec identifier.
        codec: &'static str,
        /// Frame kind expected by the codec.
        expected: WebSocketFrameKind,
        /// Frame kind received from the peer.
        received: WebSocketFrameKind,
    },
}

impl WebSocketCodecError {
    /// Build a safe encode failure.
    pub fn encode(codec: &'static str, message: impl Into<String>) -> Self {
        Self::Encode {
            codec,
            message: message.into(),
        }
    }

    /// Build a safe decode failure.
    pub fn decode(codec: &'static str, message: impl Into<String>) -> Self {
        Self::Decode {
            codec,
            message: message.into(),
        }
    }

    /// Build a size-limit failure.
    pub fn message_too_large(codec: &'static str, limit: usize, actual: usize) -> Self {
        Self::MessageTooLarge {
            codec,
            limit,
            actual,
        }
    }

    /// Build an unexpected-frame failure.
    pub fn unexpected_frame(
        codec: &'static str,
        expected: WebSocketFrameKind,
        received: WebSocketFrameKind,
    ) -> Self {
        Self::UnexpectedFrame {
            codec,
            expected,
            received,
        }
    }
}

impl fmt::Display for WebSocketCodecError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => error.fmt(formatter),
            Self::Encode { codec, message } => {
                write!(
                    formatter,
                    "could not encode WebSocket message with the {codec} codec: {message}"
                )
            }
            Self::Decode { codec, message } => {
                write!(
                    formatter,
                    "invalid WebSocket message for the {codec} codec: {message}"
                )
            }
            Self::MessageTooLarge {
                codec,
                limit,
                actual,
            } => {
                write!(
                    formatter,
                    "WebSocket message for the {codec} codec is {actual} bytes, exceeding the {limit}-byte limit"
                )
            }
            Self::UnexpectedFrame {
                codec,
                expected,
                received,
            } => {
                write!(
                    formatter,
                    "the {codec} codec expects {expected} frames, received {received}"
                )
            }
        }
    }
}

impl std::error::Error for WebSocketCodecError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            Self::Encode { .. }
            | Self::Decode { .. }
            | Self::MessageTooLarge { .. }
            | Self::UnexpectedFrame { .. } => None,
        }
    }
}

impl From<WebSocketSessionError> for WebSocketCodecError {
    fn from(error: WebSocketSessionError) -> Self {
        Self::Transport(error)
    }
}

/// Message codec used by typed WebSocket routes registered through
/// [`App::websocket`](crate::App::websocket) with the codec-aware builder.
///
/// Implementations must be safe to share across tasks, must reject payloads
/// above [`WebSocketCodec::max_message_bytes`], and must not include message
/// contents or secrets in their error strings.
pub trait WebSocketCodec: Send + Sync + 'static {
    /// Stable codec identifier used in manifest, OpenAPI, and AsyncAPI
    /// metadata.
    fn name(&self) -> &'static str;

    /// Media type describing encoded message payloads.
    fn content_type(&self) -> &'static str;

    /// Data frame kind carrying encoded messages.
    fn frame_kind(&self) -> WebSocketFrameKind;

    /// Maximum accepted encoded or decoded message size in bytes.
    fn max_message_bytes(&self) -> usize;

    /// Encode one typed message.
    fn encode<T: Serialize>(&self, message: &T) -> Result<Vec<u8>, WebSocketCodecError>;

    /// Decode one typed message from a received payload.
    fn decode<T: DeserializeOwned>(&self, payload: &[u8]) -> Result<T, WebSocketCodecError>;

    /// Encode raw payload bytes for the codec's frame kind.
    ///
    /// The default is a bounded pass-through. Override this when raw bytes need
    /// a codec wrapper or validation before hitting the wire.
    fn encode_raw(&self, payload: &[u8]) -> Result<Vec<u8>, WebSocketCodecError> {
        check_message_size(self.name(), self.max_message_bytes(), payload.len())?;
        Ok(payload.to_vec())
    }

    /// Decode raw payload bytes received in the codec's frame kind.
    ///
    /// The default is a bounded pass-through. It intentionally skips typed
    /// decoding so handlers can inspect or forward opaque binary data.
    fn decode_raw(&self, payload: &[u8]) -> Result<Vec<u8>, WebSocketCodecError> {
        check_message_size(self.name(), self.max_message_bytes(), payload.len())?;
        Ok(payload.to_vec())
    }

    /// Export codec metadata for route contracts and documentation.
    fn metadata(&self) -> WebSocketCodecInfo {
        WebSocketCodecInfo {
            name: self.name().to_owned(),
            content_type: self.content_type().to_owned(),
            frame: self.frame_kind(),
            max_message_bytes: self.max_message_bytes(),
        }
    }
}

/// Bounded JSON text codec for codec-aware typed WebSocket routes.
///
/// The default typed `.messages()` API continues to send JSON text frames
/// directly. This codec exposes the same representation through the
/// [`WebSocketCodec`] trait, including explicit size bounds and raw-byte
/// session methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonWebSocketCodec {
    max_message_bytes: usize,
}

impl Default for JsonWebSocketCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl JsonWebSocketCodec {
    /// Create a JSON codec with the default message size limit.
    pub fn new() -> Self {
        Self {
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
        }
    }

    /// Set the maximum encoded or decoded message size in bytes.
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.max_message_bytes = bytes;
        self
    }
}

impl WebSocketCodec for JsonWebSocketCodec {
    fn name(&self) -> &'static str {
        "json"
    }

    fn content_type(&self) -> &'static str {
        "application/json"
    }

    fn frame_kind(&self) -> WebSocketFrameKind {
        WebSocketFrameKind::Text
    }

    fn max_message_bytes(&self) -> usize {
        self.max_message_bytes
    }

    fn encode<T: Serialize>(&self, message: &T) -> Result<Vec<u8>, WebSocketCodecError> {
        let payload = serde_json::to_vec(message)
            .map_err(|error| WebSocketCodecError::encode(self.name(), error.to_string()))?;
        check_message_size(self.name(), self.max_message_bytes, payload.len())?;
        Ok(payload)
    }

    fn decode<T: DeserializeOwned>(&self, payload: &[u8]) -> Result<T, WebSocketCodecError> {
        check_message_size(self.name(), self.max_message_bytes, payload.len())?;
        let text = std::str::from_utf8(payload)
            .map_err(|_| WebSocketCodecError::decode(self.name(), "payload is not valid UTF-8"))?;
        serde_json::from_str(text)
            .map_err(|error| WebSocketCodecError::decode(self.name(), error.to_string()))
    }
}

/// Bounded MessagePack codec for typed WebSocket binary routes.
///
/// Messages use named-key MessagePack (the same representation as the
/// `messagepack` HTTP body/response support) and travel in binary frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessagePackCodec {
    max_message_bytes: usize,
}

impl Default for MessagePackCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl MessagePackCodec {
    /// Create a MessagePack codec with the default message size limit.
    pub fn new() -> Self {
        Self {
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
        }
    }

    /// Set the maximum encoded or decoded message size in bytes.
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.max_message_bytes = bytes;
        self
    }
}

impl WebSocketCodec for MessagePackCodec {
    fn name(&self) -> &'static str {
        "messagepack"
    }

    fn content_type(&self) -> &'static str {
        "application/msgpack"
    }

    fn frame_kind(&self) -> WebSocketFrameKind {
        WebSocketFrameKind::Binary
    }

    fn max_message_bytes(&self) -> usize {
        self.max_message_bytes
    }

    fn encode<T: Serialize>(&self, message: &T) -> Result<Vec<u8>, WebSocketCodecError> {
        let payload = rmp_serde::to_vec_named(message)
            .map_err(|error| WebSocketCodecError::encode(self.name(), error.to_string()))?;
        check_message_size(self.name(), self.max_message_bytes, payload.len())?;
        Ok(payload)
    }

    fn decode<T: DeserializeOwned>(&self, payload: &[u8]) -> Result<T, WebSocketCodecError> {
        check_message_size(self.name(), self.max_message_bytes, payload.len())?;
        if payload.is_empty() {
            return Err(WebSocketCodecError::decode(self.name(), "payload is empty"));
        }
        let mut deserializer = rmp_serde::Deserializer::new(std::io::Cursor::new(payload));
        deserializer.set_max_depth(MAX_MESSAGEPACK_DEPTH);
        let value = T::deserialize(&mut deserializer)
            .map_err(|error| WebSocketCodecError::decode(self.name(), error.to_string()))?;
        if deserializer.position() as usize != payload.len() {
            return Err(WebSocketCodecError::decode(
                self.name(),
                "payload has trailing bytes",
            ));
        }
        Ok(value)
    }
}

fn check_message_size(
    codec: &'static str,
    limit: usize,
    actual: usize,
) -> Result<(), WebSocketCodecError> {
    if actual > limit {
        Err(WebSocketCodecError::message_too_large(codec, limit, actual))
    } else {
        Ok(())
    }
}
