//! Redis Pub/Sub backend for cross-node ephemeral fan-out.

use bytes::Bytes;
use futures_util::StreamExt;
use redis::aio::ConnectionManager;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use crate::broker::{BackendFuture, Message, PubSubBackend, Subscription, SubscriptionStatus};
use crate::error::{PubSubError, PubSubResult};

pub(crate) struct RedisBackend {
    client: redis::Client,
    connection: ConnectionManager,
    prefix: String,
    capacity: usize,
}

impl RedisBackend {
    pub(crate) async fn connect(url: &str, prefix: String, capacity: usize) -> PubSubResult<Self> {
        if prefix.is_empty() || prefix.len() > 128 {
            return Err(PubSubError::new("Redis pub/sub prefix is invalid"));
        }
        let client =
            redis::Client::open(url).map_err(|_| PubSubError::new("invalid Redis pub/sub URL"))?;
        let connection = ConnectionManager::new(client.clone())
            .await
            .map_err(|_| PubSubError::new("could not connect Redis pub/sub backend"))?;
        Ok(Self {
            client,
            connection,
            prefix,
            capacity: capacity.max(1),
        })
    }

    fn channel(&self, topic: &str) -> String {
        format!("{}:{}", self.prefix, topic)
    }
}

impl PubSubBackend for RedisBackend {
    fn publish<'a>(&'a self, topic: &'a str, payload: Bytes) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut connection = self.connection.clone();
            let channel = self.channel(topic);
            let _: i64 = redis::cmd("PUBLISH")
                .arg(&channel)
                .arg(payload.as_ref())
                .query_async(&mut connection)
                .await
                .map_err(|_| PubSubError::new("Redis pub/sub publish failed"))?;
            Ok(())
        })
    }

    fn subscribe<'a>(&'a self, topic: &'a str) -> BackendFuture<'a, Subscription> {
        Box::pin(async move {
            let channel = self.channel(topic);
            let (sender, receiver) = mpsc::channel(self.capacity);
            let (status_sender, status_receiver) = watch::channel(SubscriptionStatus::Connected);
            let client = self.client.clone();
            let initial_channel = channel.clone();
            let mut pubsub = client
                .get_async_pubsub()
                .await
                .map_err(|_| PubSubError::new("could not open Redis pub/sub connection"))?;
            pubsub
                .subscribe(&initial_channel)
                .await
                .map_err(|_| PubSubError::new("Redis pub/sub subscribe failed"))?;
            let topic = topic.to_owned();
            tokio::spawn(async move {
                let mut backoff = Duration::from_millis(200);
                loop {
                    {
                        let mut messages = pubsub.on_message();
                        while let Some(message) = messages.next().await {
                            let payload: Vec<u8> = message.get_payload_bytes().to_vec();
                            if sender
                                .send(Message {
                                    topic: topic.clone(),
                                    payload: Bytes::from(payload),
                                })
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                    let _ = status_sender.send(SubscriptionStatus::Degraded(
                        "Redis pub/sub subscription lost; reconnecting".to_owned(),
                    ));
                    let mut reconnected = false;
                    while !reconnected {
                        if sender.is_closed() {
                            return;
                        }
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(5));
                        if let Ok(mut next) = client.get_async_pubsub().await
                            && next.subscribe(&channel).await.is_ok()
                        {
                            pubsub = next;
                            reconnected = true;
                        }
                    }
                    if sender.is_closed() {
                        return;
                    }
                    let _ = status_sender.send(SubscriptionStatus::Connected);
                    backoff = Duration::from_millis(200);
                }
            });
            Ok(Subscription::with_status(receiver, status_receiver))
        })
    }
}
