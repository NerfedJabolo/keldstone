//! Cooperative cancellation tokens for streams and long-running work.

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_util::Stream;
use keldstone_http::{Bytes, Response, ResponseBody, ResponseStream};
use tokio::sync::watch;

/// A cloneable cooperative cancellation signal.
#[derive(Clone)]
pub struct CancellationToken {
    sender: Arc<watch::Sender<bool>>,
}

impl fmt::Debug for CancellationToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CancellationToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancellationToken {
    /// Create an uncancelled token.
    pub fn new() -> Self {
        let (sender, _) = watch::channel(false);
        Self {
            sender: Arc::new(sender),
        }
    }

    /// Trigger cancellation for every clone.
    pub fn cancel(&self) {
        self.sender.send_replace(true);
    }

    /// Whether the token is already cancelled.
    pub fn is_cancelled(&self) -> bool {
        *self.sender.borrow()
    }

    /// Wait until the token is cancelled.
    pub async fn cancelled(&self) {
        let mut receiver = self.sender.subscribe();
        if *receiver.borrow() {
            return;
        }
        while receiver.changed().await.is_ok() {
            if *receiver.borrow() {
                return;
            }
        }
    }
}

pub(crate) fn cancel_streaming_response_on_drop(response: &mut Response, token: CancellationToken) {
    if !matches!(response.body(), ResponseBody::Stream(_)) {
        return;
    }
    let ResponseBody::Stream(inner) = std::mem::replace(response.body_mut(), ResponseBody::Empty)
    else {
        return;
    };
    *response.body_mut() = ResponseBody::stream(CancelOnDropStream { inner, token });
}

struct CancelOnDropStream {
    inner: ResponseStream,
    token: CancellationToken,
}

impl Stream for CancelOnDropStream {
    type Item = std::io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

impl Drop for CancelOnDropStream {
    fn drop(&mut self) {
        self.token.cancel();
    }
}
