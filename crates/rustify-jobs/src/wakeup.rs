//! Best-effort worker wakeup hints.
//!
//! A wakeup is only a hint that a backend may have new claimable work. It
//! never carries a job id, queue, payload, or credential. Workers must still
//! claim from the backend, and they continue to poll periodically because
//! hints can be coalesced, missed, or unsupported.

use tokio::sync::watch;

/// Fan-out for in-process wakeup hints.
///
/// The watch channel coalesces notifications: a worker that is busy or slow
/// observes at least one hint after work was published, but not necessarily
/// one hint per job. That is sufficient because a woken worker drains its
/// claimable queues with normal claims.
#[derive(Clone)]
pub(crate) struct WakeupHub {
    sender: watch::Sender<u64>,
}

impl WakeupHub {
    pub(crate) fn new() -> Self {
        let (sender, _) = watch::channel(0_u64);
        Self { sender }
    }

    pub(crate) fn subscribe(&self) -> WakeupSubscription {
        WakeupSubscription {
            receiver: self.sender.subscribe(),
        }
    }

    /// Publish a coalescing hint to every current subscriber.
    pub(crate) fn notify(&self) {
        self.sender.send_modify(|generation| {
            *generation = generation.wrapping_add(1);
        });
    }
}

/// A worker's view of a backend's best-effort wakeup hints.
pub(crate) struct WakeupSubscription {
    receiver: watch::Receiver<u64>,
}

impl WakeupSubscription {
    /// Resolve when a hint was published since the previous wait.
    ///
    /// This future is cancellation-safe. If the publisher disappears, the
    /// future stays pending; the worker's poll interval remains the fallback.
    pub(crate) async fn wait(&mut self) {
        if self.receiver.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}
