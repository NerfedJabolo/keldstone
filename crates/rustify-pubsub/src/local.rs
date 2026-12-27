//! Single-process bounded broadcast broker.

use std::collections::HashMap;
use std::sync::Mutex;

use bytes::Bytes;
use tokio::sync::mpsc;

use crate::broker::{BackendFuture, Message, PubSubBackend, Subscription};
use crate::error::PubSubError;

const DEFAULT_CAPACITY: usize = 256;
const MAX_SUBSCRIBERS_PER_TOPIC: usize = 10_000;

pub(crate) struct LocalBackend {
    topics: Mutex<HashMap<String, Vec<mpsc::Sender<Message>>>>,
    capacity: usize,
}

impl LocalBackend {
    pub(crate) fn new() -> Self {
        Self {
            topics: Mutex::new(HashMap::new()),
            capacity: DEFAULT_CAPACITY,
        }
    }
}

impl PubSubBackend for LocalBackend {
    fn publish<'a>(&'a self, topic: &'a str, payload: Bytes) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut topics = self
                .topics
                .lock()
                .map_err(|_| PubSubError::new("local pub/sub lock poisoned"))?;
            let Some(subscribers) = topics.get_mut(topic) else {
                return Ok(());
            };
            let message = Message {
                topic: topic.to_owned(),
                payload,
            };
            subscribers.retain(|sender| sender.try_send(message.clone()).is_ok());
            if subscribers.is_empty() {
                topics.remove(topic);
            }
            Ok(())
        })
    }

    fn subscribe<'a>(&'a self, topic: &'a str) -> BackendFuture<'a, Subscription> {
        Box::pin(async move {
            let mut topics = self
                .topics
                .lock()
                .map_err(|_| PubSubError::new("local pub/sub lock poisoned"))?;
            let subscribers = topics.entry(topic.to_owned()).or_default();
            if subscribers.len() >= MAX_SUBSCRIBERS_PER_TOPIC {
                return Err(PubSubError::new("local pub/sub subscriber limit reached"));
            }
            let (sender, receiver) = mpsc::channel(self.capacity);
            subscribers.push(sender);
            Ok(Subscription::new(receiver))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_publish_reaches_subscribers_and_ignores_empty_topics() {
        let pubsub = crate::PubSub::local();
        let mut subscription = pubsub.subscribe("room").await.expect("subscribe");
        assert_eq!(subscription.status(), crate::SubscriptionStatus::Connected);
        pubsub.publish("room", "hello").await.expect("publish");
        let message = subscription.recv().await.expect("message");
        assert_eq!(message.topic, "room");
        assert_eq!(message.payload, Bytes::from_static(b"hello"));
        assert!(crate::PubSub::local().publish("", "x").await.is_err());
    }
}
