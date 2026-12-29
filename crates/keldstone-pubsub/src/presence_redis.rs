//! Redis-backed multi-node presence with TTL entries and pub/sub diffs.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::error::{PubSubError, PubSubResult};
use crate::presence::{PresenceDiff, PresenceMember};
use crate::{PubSub, Subscription};

#[derive(Serialize, Deserialize)]
struct Entry {
    key: String,
    connection_id: String,
    metadata: Value,
    expires_at: u64,
}

impl Entry {
    fn into_member(self) -> PresenceMember {
        PresenceMember {
            key: self.key,
            connection_id: self.connection_id,
            metadata: self.metadata,
        }
    }
}

/// Multi-node presence shared through Redis hashes and pub/sub diffs.
#[derive(Clone)]
pub struct RedisPresence {
    connection: ConnectionManager,
    pubsub: PubSub,
    prefix: String,
    ttl: Duration,
}

impl RedisPresence {
    /// Connect to Redis. The TTL defaults to 30 seconds and is refreshed by
    /// re-tracking; expired entries are removed lazily on list/track.
    pub async fn connect(
        url: &str,
        prefix: impl Into<String>,
        ttl: Duration,
    ) -> PubSubResult<Self> {
        let prefix = prefix.into();
        if prefix.is_empty() || prefix.len() > 80 {
            return Err(PubSubError::new("presence Redis prefix is invalid"));
        }
        let client = redis::Client::open(url).map_err(|_| PubSubError::new("invalid Redis URL"))?;
        let connection = client
            .get_connection_manager()
            .await
            .map_err(|_| PubSubError::new("could not connect Redis presence backend"))?;
        let pubsub = PubSub::redis_with_prefix(url, format!("{prefix}:presence"), 256).await?;
        Ok(Self {
            connection,
            pubsub,
            prefix,
            ttl: ttl.max(Duration::from_millis(1)),
        })
    }

    fn hash_key(&self, topic: &str) -> String {
        format!("{}:presence:{}", self.prefix, topic)
    }

    /// Register metadata. Drop the guard for best-effort async cleanup or call
    /// `untrack` explicitly.
    pub async fn track(
        &self,
        topic: impl Into<String>,
        key: impl Into<String>,
        metadata: Value,
    ) -> PubSubResult<RedisPresenceGuard> {
        let topic = topic.into();
        let key = key.into();
        if topic.trim().is_empty() || key.trim().is_empty() {
            return Err(PubSubError::new("presence topic and key must not be empty"));
        }
        self.purge_expired(&topic).await?;
        let connection_id = uuid::Uuid::new_v4().to_string();
        let member = PresenceMember {
            key,
            connection_id: connection_id.clone(),
            metadata: metadata.clone(),
        };
        let entry = Entry {
            key: member.key.clone(),
            connection_id: connection_id.clone(),
            metadata,
            expires_at: expiry_unix(self.ttl),
        };
        let encoded = serde_json::to_string(&entry)
            .map_err(|_| PubSubError::new("could not encode presence entry"))?;
        let mut connection = self.connection.clone();
        let _: () = connection
            .hset(self.hash_key(&topic), &connection_id, encoded)
            .await
            .map_err(|_| PubSubError::new("could not store presence entry"))?;
        self.publish_diff(
            &topic,
            PresenceDiff {
                topic: topic.clone(),
                joins: vec![member.clone()],
                leaves: Vec::new(),
            },
        )
        .await?;
        Ok(RedisPresenceGuard {
            presence: self.clone(),
            topic,
            member,
            active: true,
        })
    }

    /// List unexpired members.
    pub async fn list(&self, topic: &str) -> PubSubResult<Vec<PresenceMember>> {
        self.purge_expired(topic).await?;
        let mut connection = self.connection.clone();
        let entries: HashMap<String, String> = connection
            .hgetall(self.hash_key(topic))
            .await
            .map_err(|_| PubSubError::new("could not list presence entries"))?;
        let mut members = entries
            .into_values()
            .filter_map(|encoded| serde_json::from_str::<Entry>(&encoded).ok())
            .map(Entry::into_member)
            .collect::<Vec<_>>();
        members.sort_by(|left, right| left.connection_id.cmp(&right.connection_id));
        Ok(members)
    }

    /// Subscribe to join/leave diffs.
    pub async fn subscribe(&self, topic: &str) -> PubSubResult<mpsc::Receiver<PresenceDiff>> {
        let subscription = self.pubsub.subscribe(topic).await?;
        let (sender, receiver) = mpsc::channel(256);
        tokio::spawn(forward_presence(subscription, sender));
        Ok(receiver)
    }

    async fn remove(&self, topic: &str, member: &PresenceMember) -> PubSubResult<()> {
        let mut connection = self.connection.clone();
        let _: () = connection
            .hdel(self.hash_key(topic), &member.connection_id)
            .await
            .map_err(|_| PubSubError::new("could not remove presence entry"))?;
        self.publish_diff(
            topic,
            PresenceDiff {
                topic: topic.to_owned(),
                joins: Vec::new(),
                leaves: vec![member.clone()],
            },
        )
        .await
    }

    async fn publish_diff(&self, topic: &str, diff: PresenceDiff) -> PubSubResult<()> {
        let encoded = serde_json::to_vec(&diff)
            .map_err(|_| PubSubError::new("could not encode presence diff"))?;
        self.pubsub.publish(topic, encoded).await
    }

    async fn purge_expired(&self, topic: &str) -> PubSubResult<()> {
        let mut connection = self.connection.clone();
        let entries: HashMap<String, String> = connection
            .hgetall(self.hash_key(topic))
            .await
            .map_err(|_| PubSubError::new("could not read presence entries"))?;
        let now = unix_now();
        let mut expired = Vec::new();
        for (connection_id, encoded) in entries {
            if serde_json::from_str::<Entry>(&encoded)
                .map(|entry| entry.expires_at <= now)
                .unwrap_or(true)
            {
                expired.push(connection_id);
            }
        }
        for connection_id in expired {
            let _: () = connection
                .hdel(self.hash_key(topic), connection_id)
                .await
                .map_err(|_| PubSubError::new("could not purge presence entry"))?;
        }
        Ok(())
    }
}

/// Guard for Redis presence; call `untrack` for deterministic cleanup.
pub struct RedisPresenceGuard {
    presence: RedisPresence,
    topic: String,
    member: PresenceMember,
    active: bool,
}

impl RedisPresenceGuard {
    /// Remove presence metadata and publish a leave diff.
    pub async fn untrack(mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let _ = self.presence.remove(&self.topic, &self.member).await;
    }
}

impl Drop for RedisPresenceGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let presence = self.presence.clone();
        let topic = self.topic.clone();
        let member = self.member.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = presence.remove(&topic, &member).await;
            });
        }
    }
}

async fn forward_presence(mut subscription: Subscription, sender: mpsc::Sender<PresenceDiff>) {
    while let Some(message) = subscription.recv().await {
        let Ok(diff) = serde_json::from_slice::<PresenceDiff>(&message.payload) else {
            continue;
        };
        if sender.send(diff).await.is_err() {
            break;
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn expiry_unix(ttl: Duration) -> u64 {
    unix_now().saturating_add(ttl.as_secs().max(1))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn redis_presence_is_shared_between_instances_when_url_is_available() {
        let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
            return;
        };
        let prefix = format!("keldstone_presence_test_{}", std::process::id());
        let first = RedisPresence::connect(&url, &prefix, Duration::from_secs(30))
            .await
            .expect("first");
        let second = RedisPresence::connect(&url, &prefix, Duration::from_secs(30))
            .await
            .expect("second");
        let mut diffs = second.subscribe("room").await.expect("subscribe");
        tokio::time::sleep(Duration::from_millis(50)).await;
        let guard = first
            .track("room", "alice", json!({"status": "online"}))
            .await
            .expect("track");
        let diff = tokio::time::timeout(Duration::from_secs(2), diffs.recv())
            .await
            .expect("timeout")
            .expect("diff");
        assert_eq!(diff.joins.len(), 1);
        assert_eq!(diff.joins[0].key, "alice");
        assert_eq!(second.list("room").await.expect("list").len(), 1);
        guard.untrack().await;
        let diff = tokio::time::timeout(Duration::from_secs(2), diffs.recv())
            .await
            .expect("timeout")
            .expect("leave");
        assert_eq!(diff.leaves.len(), 1);
        assert!(second.list("room").await.expect("list").is_empty());
    }
}
