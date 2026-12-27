//! Typed WebSocket handler and session abstractions.

use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::ops::Deref;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::websocket::{CloseCode, CloseFrame, ManagedWebSocket, Message, WebSocketSessionError};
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
