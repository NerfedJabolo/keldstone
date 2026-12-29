//! Broker boundary and subscription handle.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::{mpsc, watch};

use crate::error::{PubSubError, PubSubResult};

/// One ephemeral message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Logical topic.
    pub topic: String,
    /// Message bytes.
    pub payload: Bytes,
}

/// A bounded subscription receiver.
pub struct Subscription {
    receiver: mpsc::Receiver<Message>,
    status: watch::Receiver<SubscriptionStatus>,
}

/// Delivery health for a subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscriptionStatus {
    /// The subscription is active.
    Connected,
    /// The transport failed and the backend is reconnecting.
    Degraded(String),
    /// The subscription has closed permanently.
    Closed,
}

impl Subscription {
    pub(crate) fn new(receiver: mpsc::Receiver<Message>) -> Self {
        let (_, status) = watch::channel(SubscriptionStatus::Connected);
        Self { receiver, status }
    }

    #[cfg(any(feature = "redis", feature = "postgres"))]
    pub(crate) fn with_status(
        receiver: mpsc::Receiver<Message>,
        status: watch::Receiver<SubscriptionStatus>,
    ) -> Self {
        Self { receiver, status }
    }

    /// Current delivery health.
    pub fn status(&self) -> SubscriptionStatus {
        self.status.borrow().clone()
    }

    /// Watch delivery-health changes.
    pub fn status_receiver(&self) -> watch::Receiver<SubscriptionStatus> {
        self.status.clone()
    }

    /// Receive the next message. Returns `None` when the broker closes.
    pub async fn recv(&mut self) -> Option<Message> {
        self.receiver.recv().await
    }
}

pub(crate) type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = PubSubResult<T>> + Send + 'a>>;

pub(crate) trait PubSubBackend: Send + Sync + 'static {
    fn publish<'a>(&'a self, topic: &'a str, payload: Bytes) -> BackendFuture<'a, ()>;
    fn subscribe<'a>(&'a self, topic: &'a str) -> BackendFuture<'a, Subscription>;
}

/// Cloneable pub/sub handle.
#[derive(Clone)]
pub struct PubSub {
    backend: Arc<dyn PubSubBackend>,
}

impl std::fmt::Debug for PubSub {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("PubSub").finish_non_exhaustive()
    }
}

impl PubSub {
    pub(crate) fn from_backend(backend: Arc<dyn PubSubBackend>) -> Self {
        Self { backend }
    }

    /// Create a single-process local broker.
    pub fn local() -> Self {
        Self::from_backend(Arc::new(crate::local::LocalBackend::new()))
    }

    /// Broadcast bytes to all current local subscribers of a topic.
    pub async fn publish(&self, topic: &str, payload: impl Into<Bytes>) -> PubSubResult<()> {
        if topic.trim().is_empty() {
            return Err(PubSubError::new("topic must not be empty"));
        }
        self.backend.publish(topic, payload.into()).await
    }

    /// Subscribe to a topic with a bounded queue.
    pub async fn subscribe(&self, topic: &str) -> PubSubResult<Subscription> {
        if topic.trim().is_empty() {
            return Err(PubSubError::new("topic must not be empty"));
        }
        self.backend.subscribe(topic).await
    }

    /// Connect to a Redis Pub/Sub URL for cross-node broadcast.
    #[cfg(feature = "redis")]
    pub async fn redis(url: &str) -> PubSubResult<Self> {
        Self::redis_with_prefix(url, "keldstone_pubsub", 256).await
    }

    /// Connect to Redis with a key prefix and bounded subscriber queue.
    #[cfg(feature = "redis")]
    pub async fn redis_with_prefix(
        url: &str,
        prefix: impl Into<String>,
        capacity: usize,
    ) -> PubSubResult<Self> {
        let backend =
            crate::redis_backend::RedisBackend::connect(url, prefix.into(), capacity).await?;
        Ok(Self::from_backend(Arc::new(backend)))
    }

    /// Connect to PostgreSQL LISTEN/NOTIFY for cross-node broadcast.
    #[cfg(feature = "postgres")]
    pub async fn postgres(url: &str, prefix: impl Into<String>) -> PubSubResult<Self> {
        let backend =
            crate::postgres_backend::PostgresBackend::connect(url, prefix.into(), 256).await?;
        Ok(Self::from_backend(Arc::new(backend)))
    }
}
