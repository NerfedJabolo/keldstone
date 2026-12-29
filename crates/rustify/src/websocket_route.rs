//! Typed WebSocket handler and session abstractions.
//!
//! Typed sessions are transport-agnostic: when the route enables RFC 7692
//! `permessage-deflate` (with the `websocket-deflate` feature), the same
//! session API works for negotiated compressed connections and for clients
//! that fall back to an uncompressed connection.

use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::ops::Deref;
#[cfg(feature = "websocket-binary")]
use std::sync::Arc;

use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(feature = "websocket-binary")]
use crate::catalog::WebSocketFrameKind;
use crate::websocket::{CloseCode, CloseFrame, ManagedWebSocket, Message, WebSocketSessionError};
#[cfg(feature = "websocket-binary")]
use crate::websocket_codec::{WebSocketCodec, WebSocketCodecError};
use crate::{Ctx, Extensions};

/// A handler receiving a typed WebSocket session.
pub trait WebSocketHandler<C, S, In, Out>: Send + Sync + 'static {
    /// Handler future.
    type Future: Future<Output = ()> + Send + 'static;

    /// Invoke the handler after a successful upgrade.
    fn call(&self, session: WebSocketSession<C, S, In, Out>) -> Self::Future;
}

impl<C, S, In, Out, F, Fut> WebSocketHandler<C, S, In, Out> for F
where
    C: Send + 'static,
    S: Send + Sync + 'static,
    In: 'static,
    Out: 'static,
    F: Fn(WebSocketSession<C, S, In, Out>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    type Future = Fut;

    fn call(&self, session: WebSocketSession<C, S, In, Out>) -> Self::Future {
        self(session)
    }
}

/// A handler receiving a typed WebSocket session backed by a message codec.
#[cfg(feature = "websocket-binary")]
pub trait WebSocketCodecHandler<C, S, In, Out, K>: Send + Sync + 'static
where
    K: WebSocketCodec,
{
    /// Handler future.
    type Future: Future<Output = ()> + Send + 'static;

    /// Invoke the handler after a successful upgrade.
    fn call(&self, session: WebSocketCodecSession<C, S, In, Out, K>) -> Self::Future;
}

#[cfg(feature = "websocket-binary")]
impl<C, S, In, Out, K, F, Fut> WebSocketCodecHandler<C, S, In, Out, K> for F
where
    C: Send + 'static,
    S: Send + Sync + 'static,
    In: 'static,
    Out: 'static,
    K: WebSocketCodec,
    F: Fn(WebSocketCodecSession<C, S, In, Out, K>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    type Future = Fut;

    fn call(&self, session: WebSocketCodecSession<C, S, In, Out, K>) -> Self::Future {
        self(session)
    }
}

/// Typed WebSocket session errors.
#[derive(Debug)]
pub enum WebSocketMessageError {
    /// Transport-level session failure.
    Transport(WebSocketSessionError),
    /// Incoming text was not valid JSON for the declared message type.
    Deserialize(serde_json::Error),
    /// Outgoing message could not be serialized.
    Serialize(serde_json::Error),
    /// Binary frames are not supported by the JSON text codec.
    UnexpectedBinary,
}

impl fmt::Display for WebSocketMessageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => error.fmt(formatter),
            Self::Deserialize(error) => {
                write!(formatter, "invalid WebSocket JSON message: {error}")
            }
            Self::Serialize(error) => {
                write!(formatter, "could not serialize WebSocket message: {error}")
            }
            Self::UnexpectedBinary => {
                formatter.write_str("binary WebSocket messages are not supported")
            }
        }
    }
}

impl std::error::Error for WebSocketMessageError {}

/// A typed WebSocket connection with access to the handshake context.
///
/// The session transparently supports compressed and uncompressed connections
/// when the route opts into `permessage-deflate`; handlers still receive the
/// same typed text/JSON messages.
pub struct WebSocketSession<C, S, In, Out> {
    ctx: Ctx<C, S>,
    socket: ManagedWebSocket,
    _marker: PhantomData<fn() -> (In, Out)>,
}

impl<C, S, In, Out> WebSocketSession<C, S, In, Out> {
    pub(crate) fn new(ctx: Ctx<C, S>, socket: ManagedWebSocket) -> Self {
        Self {
            ctx,
            socket,
            _marker: PhantomData,
        }
    }

    /// Borrow typed request extensions.
    pub fn extensions(&self) -> &Extensions {
        self.ctx.extensions()
    }

    /// Mutably access typed request extensions.
    pub fn extensions_mut(&mut self) -> &mut Extensions {
        self.ctx.extensions_mut()
    }

    /// Close with the supplied code and reason.
    pub async fn close(
        &mut self,
        code: CloseCode,
        reason: &str,
    ) -> Result<(), WebSocketMessageError> {
        self.socket
            .send(Message::Close(Some(CloseFrame {
                code,
                reason: reason.to_owned().into(),
            })))
            .await
            .map_err(WebSocketMessageError::Transport)?;
        // Give the peer a bounded chance to complete the close handshake
        // before the upgrade future returns and tears down the connection.
        let _ = tokio::time::timeout(std::time::Duration::from_millis(250), async {
            loop {
                match self.socket.recv().await {
                    Ok(Some(Message::Close(_))) | Ok(None) | Err(_) => break,
                    Ok(Some(_)) => {}
                }
            }
        })
        .await;
        Ok(())
    }
}

impl<C, S, In, Out> WebSocketSession<C, S, In, Out>
where
    In: DeserializeOwned,
    Out: Serialize,
{
    /// Receive the next typed JSON message. Control frames are handled
    /// internally; a close frame returns `None`.
    pub async fn recv(&mut self) -> Result<Option<In>, WebSocketMessageError> {
        loop {
            let message = match self.socket.recv().await {
                Ok(Some(message)) => message,
                Ok(None) => return Ok(None),
                Err(error) => return Err(WebSocketMessageError::Transport(error)),
            };
            match message {
                Message::Text(text) => {
                    let value = match serde_json::from_str(&text) {
                        Ok(value) => value,
                        Err(error) => {
                            let _ = self.close(CloseCode::Invalid, "invalid JSON message").await;
                            return Err(WebSocketMessageError::Deserialize(error));
                        }
                    };
                    return Ok(Some(value));
                }
                Message::Binary(_) => {
                    let _ = self
                        .close(CloseCode::Unsupported, "binary messages are not supported")
                        .await;
                    return Err(WebSocketMessageError::UnexpectedBinary);
                }
                Message::Ping(payload) => {
                    self.socket
                        .send(Message::Pong(payload))
                        .await
                        .map_err(WebSocketMessageError::Transport)?;
                }
                Message::Pong(_) | Message::Frame(_) => {}
                Message::Close(_) => return Ok(None),
            }
        }
    }

    /// Send one typed JSON message.
    pub async fn send(&mut self, message: Out) -> Result<(), WebSocketMessageError> {
        let encoded = serde_json::to_string(&message).map_err(WebSocketMessageError::Serialize)?;
        self.socket
            .send(Message::Text(encoded.into()))
            .await
            .map_err(WebSocketMessageError::Transport)
    }
}

impl<C, S, In, Out> Deref for WebSocketSession<C, S, In, Out> {
    type Target = Ctx<C, S>;

    fn deref(&self) -> &Self::Target {
        &self.ctx
    }
}

/// A codec-backed typed WebSocket connection with access to the handshake
/// context.
///
/// Typed messages are encoded and decoded through `K`. Control frames are
/// handled internally. Malformed payloads close with `1007`, unexpected data
/// frames close with `1003`, and oversized messages close with `1009`.
/// Compression negotiation, when enabled on the route, does not change the
/// codec's frame kind, size limits, or close behavior.
#[cfg(feature = "websocket-binary")]
pub struct WebSocketCodecSession<C, S, In, Out, K> {
    ctx: Ctx<C, S>,
    socket: ManagedWebSocket,
    codec: Arc<K>,
    _marker: PhantomData<fn() -> (In, Out)>,
}

#[cfg(feature = "websocket-binary")]
impl<C, S, In, Out, K> WebSocketCodecSession<C, S, In, Out, K> {
    pub(crate) fn new(ctx: Ctx<C, S>, socket: ManagedWebSocket, codec: Arc<K>) -> Self {
        Self {
            ctx,
            socket,
            codec,
            _marker: PhantomData,
        }
    }

    /// Borrow the configured codec.
    pub fn codec(&self) -> &K {
        self.codec.as_ref()
    }

    /// Borrow typed request extensions.
    pub fn extensions(&self) -> &Extensions {
        self.ctx.extensions()
    }

    /// Mutably access typed request extensions.
    pub fn extensions_mut(&mut self) -> &mut Extensions {
        self.ctx.extensions_mut()
    }

    /// Close with the supplied code and reason.
    pub async fn close(
        &mut self,
        code: CloseCode,
        reason: &str,
    ) -> Result<(), WebSocketCodecError> {
        self.socket
            .send(Message::Close(Some(CloseFrame {
                code,
                reason: reason.to_owned().into(),
            })))
            .await
            .map_err(WebSocketCodecError::Transport)?;
        // Give the peer a bounded chance to complete the close handshake
        // before the upgrade future returns and tears down the connection.
        let _ = tokio::time::timeout(std::time::Duration::from_millis(250), async {
            loop {
                match self.socket.recv().await {
                    Ok(Some(Message::Close(_))) | Ok(None) | Err(_) => break,
                    Ok(Some(_)) => {}
                }
            }
        })
        .await;
        Ok(())
    }
}

#[cfg(feature = "websocket-binary")]
impl<C, S, In, Out, K> WebSocketCodecSession<C, S, In, Out, K>
where
    K: WebSocketCodec,
{
    async fn recv_payload(&mut self) -> Result<Option<Vec<u8>>, WebSocketCodecError> {
        loop {
            let message = match self.socket.recv().await {
                Ok(Some(message)) => message,
                Ok(None) => return Ok(None),
                Err(error) => return Err(WebSocketCodecError::Transport(error)),
            };
            let expected = self.codec.frame_kind();
            let payload = match message {
                Message::Text(text) => {
                    if expected != WebSocketFrameKind::Text {
                        return Err(WebSocketCodecError::unexpected_frame(
                            self.codec.name(),
                            expected,
                            WebSocketFrameKind::Text,
                        ));
                    }
                    text.as_str().as_bytes().to_vec()
                }
                Message::Binary(payload) => {
                    if expected != WebSocketFrameKind::Binary {
                        return Err(WebSocketCodecError::unexpected_frame(
                            self.codec.name(),
                            expected,
                            WebSocketFrameKind::Binary,
                        ));
                    }
                    payload.to_vec()
                }
                Message::Ping(payload) => {
                    self.socket
                        .send(Message::Pong(payload))
                        .await
                        .map_err(WebSocketCodecError::Transport)?;
                    continue;
                }
                Message::Pong(_) | Message::Frame(_) => continue,
                Message::Close(_) => return Ok(None),
            };
            let limit = self.codec.max_message_bytes();
            if payload.len() > limit {
                return Err(WebSocketCodecError::message_too_large(
                    self.codec.name(),
                    limit,
                    payload.len(),
                ));
            }
            return Ok(Some(payload));
        }
    }

    fn encode_frame(&self, payload: Vec<u8>) -> Result<Message, WebSocketCodecError> {
        match self.codec.frame_kind() {
            WebSocketFrameKind::Text => String::from_utf8(payload)
                .map(|text| Message::Text(text.into()))
                .map_err(|_| {
                    WebSocketCodecError::encode(
                        self.codec.name(),
                        "codec produced a non-UTF-8 text payload",
                    )
                }),
            WebSocketFrameKind::Binary => Ok(Message::Binary(payload.into())),
        }
    }

    async fn close_after_error(&mut self, error: &WebSocketCodecError) {
        let (code, reason) = match error {
            WebSocketCodecError::Transport(_) => return,
            WebSocketCodecError::Encode { .. } => (CloseCode::Error, "message codec failure"),
            WebSocketCodecError::Decode { .. } => (CloseCode::Invalid, "invalid message"),
            WebSocketCodecError::MessageTooLarge { .. } => (CloseCode::Size, "message too large"),
            WebSocketCodecError::UnexpectedFrame { .. } => {
                (CloseCode::Unsupported, "unexpected message frame")
            }
        };
        let _ = self.close(code, reason).await;
    }

    /// Receive the next raw data-frame payload without typed decoding.
    ///
    /// Control frames are handled internally; a close frame returns `None`.
    pub async fn recv_raw(&mut self) -> Result<Option<Vec<u8>>, WebSocketCodecError> {
        let payload = match self.recv_payload().await {
            Ok(Some(payload)) => payload,
            Ok(None) => return Ok(None),
            Err(error) => {
                self.close_after_error(&error).await;
                return Err(error);
            }
        };
        match self.codec.decode_raw(&payload) {
            Ok(payload) => Ok(Some(payload)),
            Err(error) => {
                self.close_after_error(&error).await;
                Err(error)
            }
        }
    }

    /// Send raw payload bytes using the codec's declared frame kind.
    pub async fn send_raw(&mut self, payload: impl AsRef<[u8]>) -> Result<(), WebSocketCodecError> {
        let payload = self.codec.encode_raw(payload.as_ref())?;
        let limit = self.codec.max_message_bytes();
        if payload.len() > limit {
            return Err(WebSocketCodecError::message_too_large(
                self.codec.name(),
                limit,
                payload.len(),
            ));
        }
        let frame = self.encode_frame(payload)?;
        self.socket
            .send(frame)
            .await
            .map_err(WebSocketCodecError::Transport)
    }
}

#[cfg(feature = "websocket-binary")]
impl<C, S, In, Out, K> WebSocketCodecSession<C, S, In, Out, K>
where
    In: DeserializeOwned,
    K: WebSocketCodec,
{
    /// Receive the next typed message through the codec. Control frames are
    /// handled internally; a close frame returns `None`.
    pub async fn recv(&mut self) -> Result<Option<In>, WebSocketCodecError> {
        let payload = match self.recv_payload().await {
            Ok(Some(payload)) => payload,
            Ok(None) => return Ok(None),
            Err(error) => {
                self.close_after_error(&error).await;
                return Err(error);
            }
        };
        match self.codec.decode(&payload) {
            Ok(message) => Ok(Some(message)),
            Err(error) => {
                self.close_after_error(&error).await;
                Err(error)
            }
        }
    }
}

#[cfg(feature = "websocket-binary")]
impl<C, S, In, Out, K> WebSocketCodecSession<C, S, In, Out, K>
where
    Out: Serialize,
    K: WebSocketCodec,
{
    /// Send one typed message through the codec.
    pub async fn send(&mut self, message: Out) -> Result<(), WebSocketCodecError> {
        let payload = self.codec.encode(&message)?;
        let limit = self.codec.max_message_bytes();
        if payload.len() > limit {
            return Err(WebSocketCodecError::message_too_large(
                self.codec.name(),
                limit,
                payload.len(),
            ));
        }
        let frame = self.encode_frame(payload)?;
        self.socket
            .send(frame)
            .await
            .map_err(WebSocketCodecError::Transport)
    }
}

#[cfg(feature = "websocket-binary")]
impl<C, S, In, Out, K> Deref for WebSocketCodecSession<C, S, In, Out, K> {
    type Target = Ctx<C, S>;

    fn deref(&self) -> &Self::Target {
        &self.ctx
    }
}
