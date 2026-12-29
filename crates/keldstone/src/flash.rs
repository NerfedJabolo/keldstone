//! Session-backed one-shot flash messages.
//!
//! Register [`Sessions`](crate::sessions::Sessions) outside [`Flash`]. The flash
//! middleware moves messages from the session into the request-scoped
//! [`FlashMessages`] extension at the start of the request and writes newly
//! queued messages back after the inner pipeline completes. Messages are
//! therefore consumed once and are bounded in count and byte length.

use std::fmt;
use std::sync::{Arc, Mutex};

use http::StatusCode;

use crate::ProblemDetails;
use crate::layer::{Middleware, NextHttp, RequestContext, ResponseFuture};
use crate::sessions::Session;

/// The reserved session key used to store pending flash messages.
pub const FLASH_SESSION_KEY: &str = "__keldstone_flash";

/// A flash-message operation failed or exceeded the configured bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashError {
    /// The session has more pending messages than the configured maximum.
    TooManyMessages {
        /// The configured maximum.
        max_messages: usize,
    },
    /// One message exceeds the configured byte limit.
    MessageTooLarge {
        /// The configured maximum in bytes.
        max_bytes: usize,
    },
    /// The request flash state was unavailable.
    Unavailable,
}

impl fmt::Display for FlashError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyMessages { max_messages } => write!(
                formatter,
                "flash message limit reached ({max_messages} messages)"
            ),
            Self::MessageTooLarge { max_bytes } => {
                write!(formatter, "flash message exceeds {max_bytes} bytes")
            }
            Self::Unavailable => formatter.write_str("flash message state is unavailable"),
        }
    }
}

impl std::error::Error for FlashError {}

/// Flash middleware bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlashLimits {
    /// Maximum pending messages per direction (incoming or outgoing).
    pub max_messages: usize,
    /// Maximum byte length of one message.
    pub max_message_bytes: usize,
}

impl Default for FlashLimits {
    fn default() -> Self {
        Self {
            max_messages: 8,
            max_message_bytes: 4096,
        }
    }
}

/// Middleware that moves one-shot flash messages through a session.
///
/// The middleware requires a `Sessions` middleware registered outside it. It
/// removes incoming messages from the session before the handler runs and
/// writes outgoing messages after the handler returns.
#[derive(Debug, Clone)]
pub struct Flash {
    limits: FlashLimits,
}

impl Default for Flash {
    fn default() -> Self {
        Self::new()
    }
}

impl Flash {
    /// Create flash middleware with default bounds (8 messages, 4096 bytes each).
    pub fn new() -> Self {
        Self {
            limits: FlashLimits::default(),
        }
    }

    /// Set the maximum number of pending messages per direction.
    pub fn max_messages(mut self, max_messages: usize) -> Self {
        self.limits.max_messages = max_messages;
        self
    }

    /// Set the maximum byte length of one message.
    pub fn max_message_bytes(mut self, max_message_bytes: usize) -> Self {
        self.limits.max_message_bytes = max_message_bytes;
        self
    }

    /// The configured bounds.
    pub fn limits(&self) -> FlashLimits {
        self.limits
    }
}

struct FlashState {
    incoming: Vec<String>,
    outgoing: Vec<String>,
    limits: FlashLimits,
}

/// Request-scoped flash messages.
///
/// Incoming messages were removed from the session at the start of the
/// request. [`FlashMessages::push`] queues messages that the middleware writes
/// to the session after the handler succeeds or returns.
#[derive(Clone)]
pub struct FlashMessages {
    state: Arc<Mutex<FlashState>>,
}

impl fmt::Debug for FlashMessages {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.lock();
        formatter
            .debug_struct("FlashMessages")
            .field(
                "incoming",
                &state.as_ref().map(|state| &state.incoming).ok(),
            )
            .field(
                "outgoing",
                &state.as_ref().map(|state| &state.outgoing).ok(),
            )
            .finish()
    }
}

impl FlashMessages {
    fn new(incoming: Vec<String>, limits: FlashLimits) -> Self {
        Self {
            state: Arc::new(Mutex::new(FlashState {
                incoming,
                outgoing: Vec::new(),
                limits,
            })),
        }
    }

    /// Incoming messages for this request.
    pub fn incoming(&self) -> Vec<String> {
        self.state
            .lock()
            .map(|state| state.incoming.clone())
            .unwrap_or_default()
    }

    /// Number of incoming messages.
    pub fn len(&self) -> usize {
        self.state
            .lock()
            .map(|state| state.incoming.len())
            .unwrap_or(0)
    }

    /// Whether there are no incoming messages.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Borrow the incoming messages as a cloned list.
    pub fn messages(&self) -> Vec<String> {
        self.incoming()
    }

    /// Queue one outgoing flash message.
    pub fn push(&self, message: impl Into<String>) -> Result<(), FlashError> {
        let message = message.into();
        let mut state = self.state.lock().map_err(|_| FlashError::Unavailable)?;
        let limits = state.limits;
        if message.len() > limits.max_message_bytes {
            return Err(FlashError::MessageTooLarge {
                max_bytes: limits.max_message_bytes,
            });
        }
        if state.outgoing.len() >= limits.max_messages {
            return Err(FlashError::TooManyMessages {
                max_messages: limits.max_messages,
            });
        }
        state.outgoing.push(message);
        Ok(())
    }

    fn outgoing(&self) -> Vec<String> {
        self.state
            .lock()
            .map(|state| state.outgoing.clone())
            .unwrap_or_default()
    }
}

impl<S> Middleware<S> for Flash
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let Some(session) = ctx.extensions().get::<Session>().cloned() else {
                return crate::response::problem_response(
                    &ProblemDetails::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                    )
                    .with_detail("flash middleware requires sessions middleware outside it"),
                );
            };
            let incoming = load_incoming(&session, self.limits);
            let flash = FlashMessages::new(incoming, self.limits);
            ctx.extensions_mut().insert(flash.clone());
            let response = next.run(ctx).await;
            let outgoing = flash.outgoing();
            if !outgoing.is_empty() && !session.is_destroyed() {
                let _ = session.remove(FLASH_SESSION_KEY);
                if session.set(FLASH_SESSION_KEY, outgoing).is_err() {
                    return crate::response::internal_server_error();
                }
            }
            response
        })
    }
}

fn load_incoming(session: &Session, limits: FlashLimits) -> Vec<String> {
    let Some(raw) = session.get::<serde_json::Value>(FLASH_SESSION_KEY) else {
        return Vec::new();
    };
    let _ = session.remove(FLASH_SESSION_KEY);
    let Ok(mut messages) = serde_json::from_value::<Vec<String>>(raw) else {
        return Vec::new();
    };
    messages.retain(|message| message.len() <= limits.max_message_bytes);
    messages.truncate(limits.max_messages);
    messages
}
