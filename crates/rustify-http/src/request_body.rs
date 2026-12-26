//! Streamed request-body handles.

use std::fmt;
use std::io;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::{Mutex, mpsc};

/// A failure while reading a streamed request body.
#[derive(Debug)]
pub enum RequestBodyError {
    /// The body exceeded the configured limit.
    TooLarge,
    /// The body-read timeout elapsed.
    TimedOut,
    /// The peer closed the body before its framing completed.
    Incomplete,
    /// The request-body framing was malformed.
    Malformed,
    /// The transport returned an I/O error.
    Io(io::Error),
}

impl fmt::Display for RequestBodyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => formatter.write_str("request body too large"),
            Self::TimedOut => formatter.write_str("request body timed out"),
            Self::Incomplete => formatter.write_str("request body ended early"),
            Self::Malformed => formatter.write_str("malformed request body"),
            Self::Io(error) => write!(formatter, "request body I/O error: {error}"),
        }
    }
}

impl std::error::Error for RequestBodyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

/// A shared, owned handle to a streamed request body.
///
/// Clones share the same chunk sequence. The engine applies both a decoded
/// size limit and a bounded channel, so a handler that stops polling applies
/// backpressure to the peer.
#[derive(Clone)]
pub struct RequestBody {
    receiver: Arc<Mutex<mpsc::Receiver<Result<Bytes, RequestBodyError>>>>,
}

impl fmt::Debug for RequestBody {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RequestBody(..)")
    }
}

impl RequestBody {
    /// Create a body handle from a bounded engine channel.
    ///
    /// This is used by transports and opt-in body transformations that already
    /// own a streaming source. Clones share the same chunk sequence.
    pub fn from_receiver(receiver: mpsc::Receiver<Result<Bytes, RequestBodyError>>) -> Self {
        Self {
            receiver: Arc::new(Mutex::new(receiver)),
        }
    }

    /// Read the next decoded chunk, or `None` at the end of the body.
    pub async fn next_chunk(&self) -> Result<Option<Bytes>, RequestBodyError> {
        self.receiver.lock().await.recv().await.transpose()
    }

    /// Read the complete remaining body into memory.
    ///
    /// Prefer [`Self::next_chunk`] for large uploads. The engine's body limit
    /// still applies to the complete stream.
    pub async fn read_to_end(&self) -> Result<Vec<u8>, RequestBodyError> {
        let mut body = Vec::new();
        while let Some(chunk) = self.next_chunk().await? {
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}
