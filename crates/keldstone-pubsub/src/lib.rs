//! Ephemeral typed pub/sub and presence.
//!
//! Fan-out is at-most-once and intentionally does not provide a durable message
//! log; use `keldstone-jobs` or application storage for durable work. The local
//! broker and presence tracker are single-process. The Redis feature provides
//! cross-node broadcast using Redis Pub/Sub.

mod bridge;
mod broker;
mod error;
mod local;
#[cfg(feature = "postgres")]
mod postgres_backend;
#[cfg(feature = "presence")]
mod presence;
#[cfg(feature = "presence-postgres")]
mod presence_postgres;
#[cfg(feature = "presence-redis")]
mod presence_redis;
#[cfg(feature = "redis")]
mod redis_backend;
pub mod schema;

#[cfg(feature = "bridge-ws")]
pub use bridge::ws_bridge::websocket_bridge;
pub use broker::{Message, PubSub, Subscription, SubscriptionStatus};
pub use error::{PubSubError, PubSubResult};
#[cfg(feature = "presence")]
pub use presence::{Presence, PresenceDiff, PresenceGuard, PresenceMember};
#[cfg(feature = "presence-postgres")]
pub use presence_postgres::{PostgresPresence, PostgresPresenceGuard};
#[cfg(feature = "presence-redis")]
pub use presence_redis::{RedisPresence, RedisPresenceGuard};
#[cfg(feature = "presence-postgres")]
pub use schema::{POSTGRES_PRESENCE_SCHEMA_SQL, POSTGRES_PRESENCE_TABLE_SQL};

#[cfg(all(test, feature = "redis"))]
mod redis_tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn redis_pubsub_round_trips_when_url_is_available() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let prefix = format!("keldstone_pubsub_test_{}", std::process::id());
        let pubsub = PubSub::redis_with_prefix(&url, prefix, 16)
            .await
            .expect("redis pubsub");
        let mut subscription = pubsub.subscribe("room").await.expect("subscribe");
        pubsub.publish("room", "hello").await.expect("publish");
        let message = tokio::time::timeout(Duration::from_secs(2), subscription.recv())
            .await
            .expect("timeout")
            .expect("message");
        assert_eq!(message.topic, "room");
        assert_eq!(message.payload, bytes::Bytes::from_static(b"hello"));
    }

    #[tokio::test]
    async fn redis_pubsub_reports_degraded_and_reconnects_after_listener_disconnect() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let prefix = format!("keldstone_reconnect_test_{}", std::process::id());
        let pubsub = PubSub::redis_with_prefix(&url, prefix, 16)
            .await
            .expect("redis pubsub");
        let mut subscription = pubsub.subscribe("room").await.expect("subscribe");
        let mut status = subscription.status_receiver();
        let client = redis::Client::open(url.as_str()).expect("redis client");
        let mut connection = client
            .get_multiplexed_async_connection()
            .await
            .expect("killer connection");
        let _: i64 = redis::cmd("CLIENT")
            .arg("KILL")
            .arg("TYPE")
            .arg("pubsub")
            .query_async(&mut connection)
            .await
            .expect("kill pubsub clients");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                status.changed().await.expect("status watch");
                if matches!(*status.borrow(), SubscriptionStatus::Degraded(_)) {
                    break;
                }
            }
        })
        .await
        .expect("degraded status");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if *status.borrow() == SubscriptionStatus::Connected {
                    break;
                }
                status.changed().await.expect("status watch");
            }
        })
        .await
        .expect("reconnected status");
        pubsub.publish("room", "again").await.expect("publish");
        let message = tokio::time::timeout(Duration::from_secs(2), subscription.recv())
            .await
            .expect("timeout")
            .expect("message");
        assert_eq!(message.payload, bytes::Bytes::from_static(b"again"));
    }
}

#[cfg(all(test, feature = "postgres"))]
mod postgres_tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn postgres_pubsub_round_trips_when_url_is_available() {
        let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
            return;
        };
        let prefix = format!("keldstone_pubsub_test_{}", std::process::id());
        let pubsub = PubSub::postgres(&url, prefix)
            .await
            .expect("postgres pubsub");
        let mut subscription = pubsub.subscribe("room").await.expect("subscribe");
        tokio::time::sleep(Duration::from_millis(50)).await;
        pubsub.publish("room", "hello").await.expect("publish");
        let message = tokio::time::timeout(Duration::from_secs(2), subscription.recv())
            .await
            .expect("timeout")
            .expect("message");
        assert_eq!(message.topic, "room");
        assert_eq!(message.payload, bytes::Bytes::from_static(b"hello"));
    }
}
