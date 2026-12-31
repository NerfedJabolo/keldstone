//! Small cooperative cancellation token for job handlers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

/// A cloneable cooperative cancellation token.
#[derive(Clone, Default)]
pub struct JobCancellationToken {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    cancelled: AtomicBool,
    notify: Notify,
}

impl std::fmt::Debug for JobCancellationToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JobCancellationToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl JobCancellationToken {
    /// Create a token that is not cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Request cancellation.
    pub fn cancel(&self) {
        if !self.inner.cancelled.swap(true, Ordering::SeqCst) {
            self.inner.notify.notify_waiters();
        }
    }

    /// Whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// Resolve once cancellation is requested.
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let notified = self.inner.notify.notified();
        tokio::pin!(notified);
        // Register before the second check so a concurrent cancel cannot be lost.
        notified.as_mut().enable();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

/// Cancels a token when dropped, unless [`CancelOnDrop::disarm`] is called.
///
/// The worker keeps this guard around handler execution so that cancelling or
/// dropping the job future, including while unwinding from a handler panic,
/// still notifies cooperative handler work that its job is gone.
pub(crate) struct CancelOnDrop {
    token: Option<JobCancellationToken>,
}

impl CancelOnDrop {
    pub(crate) fn new(token: JobCancellationToken) -> Self {
        Self { token: Some(token) }
    }

    /// Leave the token uncancelled when the handler finishes normally.
    pub(crate) fn disarm(mut self) {
        self.token.take();
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            token.cancel();
        }
    }
}
