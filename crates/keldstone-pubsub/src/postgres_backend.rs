//! PostgreSQL LISTEN/NOTIFY backend for cross-node ephemeral broadcast.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use std::time::Duration;
use tokio::sync::{mpsc, watch};

use crate::broker::{BackendFuture, Message, PubSubBackend, Subscription, SubscriptionStatus};
use crate::error::{PubSubError, PubSubResult};

const MAX_NOTIFY_BYTES: usize = 7_000;

pub(crate) struct PostgresBackend {
    pool: PgPool,
    prefix: String,
    capacity: usize,
}

impl PostgresBackend {
    pub(crate) async fn connect(url: &str, prefix: String, capacity: usize) -> PubSubResult<Self> {
        if prefix.is_empty() || prefix.len() > 100 {
            return Err(PubSubError::new("Postgres pub/sub prefix is invalid"));
        }
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect(url)
            .await
            .map_err(|_| PubSubError::new("could not connect Postgres pub/sub backend"))?;
        Ok(Self {
            pool,
            prefix,
            capacity: capacity.max(1),
        })
    }

    fn channel(&self, topic: &str) -> String {
        format!("{}:{}", self.prefix, topic)
    }
}

impl PubSubBackend for PostgresBackend {
    fn publish<'a>(&'a self, topic: &'a str, payload: Bytes) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let channel = self.channel(topic);
            if channel.len() > 63 {
                return Err(PubSubError::new(
                    "Postgres pub/sub channel name is too long",
                ));
            }
            if payload.len() > MAX_NOTIFY_BYTES {
                return Err(PubSubError::new("Postgres pub/sub payload is too large"));
            }
            let encoded = STANDARD.encode(payload);
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(channel)
                .bind(encoded)
                .execute(&self.pool)
                .await
                .map_err(|_| PubSubError::new("Postgres pub/sub publish failed"))?;
            Ok(())
        })
    }

    fn subscribe<'a>(&'a self, topic: &'a str) -> BackendFuture<'a, Subscription> {
        Box::pin(async move {
            let channel = self.channel(topic);
            if channel.len() > 63 {
                return Err(PubSubError::new(
                    "Postgres pub/sub channel name is too long",
                ));
            }
            let mut listener = PgListener::connect_with(&self.pool)
                .await
                .map_err(|_| PubSubError::new("could not open Postgres pub/sub listener"))?;
            listener
                .listen(&channel)
                .await
                .map_err(|_| PubSubError::new("Postgres pub/sub subscribe failed"))?;
            let (sender, receiver) = mpsc::channel(self.capacity);
            let (status_sender, status_receiver) = watch::channel(SubscriptionStatus::Connected);
            let pool = self.pool.clone();
            let topic = topic.to_owned();
            tokio::spawn(async move {
                let mut backoff = Duration::from_millis(200);
                loop {
                    loop {
                        let notification = match listener.recv().await {
                            Ok(notification) => notification,
                            Err(_) => break,
                        };
                        let Ok(payload) = STANDARD.decode(notification.payload()) else {
                            continue;
                        };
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
                    let _ = status_sender.send(SubscriptionStatus::Degraded(
                        "Postgres LISTEN connection lost; reconnecting".to_owned(),
                    ));
                    loop {
                        if sender.is_closed() {
                            return;
                        }
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(5));
                        let Ok(mut next) = PgListener::connect_with(&pool).await else {
                            continue;
                        };
                        if next.listen(&channel).await.is_err() {
                            continue;
                        }
                        listener = next;
                        break;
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
