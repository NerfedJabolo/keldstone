//! PostgreSQL-backed multi-node presence with TTL entries and pub/sub diffs.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sqlx::{PgPool, Row};
use tokio::sync::mpsc;

use crate::error::{PubSubError, PubSubResult};
use crate::presence::{PresenceDiff, PresenceMember};
use crate::{PubSub, Subscription};

const PRESENCE_DDL: &str = "CREATE TABLE IF NOT EXISTS rustify_presence (\
prefix VARCHAR(120) NOT NULL, \
topic VARCHAR(255) NOT NULL, \
connection_id VARCHAR(64) NOT NULL, \
key VARCHAR(255) NOT NULL, \
metadata TEXT NOT NULL, \
expires_at BIGINT NOT NULL, \
PRIMARY KEY (prefix, topic, connection_id))";

/// Multi-node presence shared through PostgreSQL rows and LISTEN/NOTIFY diffs.
#[derive(Clone)]
pub struct PostgresPresence {
    pool: PgPool,
    pubsub: PubSub,
    prefix: String,
    ttl: Duration,
}

impl PostgresPresence {
    /// Connect to PostgreSQL, ensure the presence table exists, and join the
    /// presence notification channel. Entries expire lazily on list/track.
    pub async fn connect(
        url: &str,
        prefix: impl Into<String>,
        ttl: Duration,
    ) -> PubSubResult<Self> {
        let prefix = prefix.into();
        if prefix.is_empty() || prefix.len() > 40 {
            return Err(PubSubError::new("presence Postgres prefix is invalid"));
        }
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect(url)
            .await
            .map_err(|_| PubSubError::new("could not connect Postgres presence backend"))?;
        sqlx::query(PRESENCE_DDL)
            .execute(&pool)
            .await
            .map_err(|_| PubSubError::new("could not initialize Postgres presence table"))?;
        let pubsub = PubSub::postgres(url, format!("{prefix}:presence")).await?;
        Ok(Self {
            pool,
            pubsub,
            prefix,
            ttl: ttl.max(Duration::from_millis(1)),
        })
    }

    /// Register metadata. Drop the guard for best-effort cleanup or call
    /// `untrack` explicitly.
    pub async fn track(
        &self,
        topic: impl Into<String>,
        key: impl Into<String>,
        metadata: Value,
    ) -> PubSubResult<PostgresPresenceGuard> {
        let topic = topic.into();
        let key = key.into();
        if topic.trim().is_empty() || key.trim().is_empty() {
            return Err(PubSubError::new("presence topic and key must not be empty"));
        }
        self.purge_expired(&topic).await?;
        let connection_id = uuid::Uuid::new_v4().to_string();
        let member = PresenceMember {
            key: key.clone(),
            connection_id: connection_id.clone(),
            metadata: metadata.clone(),
        };
        let encoded = serde_json::to_string(&metadata)
            .map_err(|_| PubSubError::new("could not encode presence metadata"))?;
        sqlx::query(
            "INSERT INTO rustify_presence \
             (prefix, topic, connection_id, key, metadata, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&self.prefix)
        .bind(&topic)
        .bind(&connection_id)
        .bind(&key)
        .bind(encoded)
        .bind(expiry_unix(self.ttl))
        .execute(&self.pool)
        .await
        .map_err(|_| PubSubError::new("could not store Postgres presence entry"))?;
        self.publish_diff(
            &topic,
            PresenceDiff {
                topic: topic.clone(),
                joins: vec![member.clone()],
                leaves: Vec::new(),
            },
        )
        .await?;
        Ok(PostgresPresenceGuard {
            presence: self.clone(),
            topic,
            member,
            active: true,
        })
    }

    /// List unexpired members.
    pub async fn list(&self, topic: &str) -> PubSubResult<Vec<PresenceMember>> {
        self.purge_expired(topic).await?;
        let rows = sqlx::query(
            "SELECT key, connection_id, metadata FROM rustify_presence \
             WHERE prefix = $1 AND topic = $2 AND expires_at > $3 \
             ORDER BY connection_id",
        )
        .bind(&self.prefix)
        .bind(topic)
        .bind(unix_now() as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| PubSubError::new("could not list Postgres presence entries"))?;
        let mut members = Vec::with_capacity(rows.len());
        for row in rows {
            let metadata: String = row
                .try_get("metadata")
                .map_err(|_| PubSubError::new("invalid Postgres presence row"))?;
            let metadata: Value = serde_json::from_str(&metadata)
                .map_err(|_| PubSubError::new("invalid Postgres presence metadata"))?;
            members.push(PresenceMember {
                key: row
                    .try_get("key")
                    .map_err(|_| PubSubError::new("invalid Postgres presence row"))?,
                connection_id: row
                    .try_get("connection_id")
                    .map_err(|_| PubSubError::new("invalid Postgres presence row"))?,
                metadata,
            });
        }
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
        sqlx::query(
            "DELETE FROM rustify_presence \
             WHERE prefix = $1 AND topic = $2 AND connection_id = $3",
        )
        .bind(&self.prefix)
        .bind(topic)
        .bind(&member.connection_id)
        .execute(&self.pool)
        .await
        .map_err(|_| PubSubError::new("could not remove Postgres presence entry"))?;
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
        sqlx::query(
            "DELETE FROM rustify_presence \
             WHERE prefix = $1 AND topic = $2 AND expires_at <= $3",
        )
        .bind(&self.prefix)
        .bind(topic)
        .bind(unix_now() as i64)
        .execute(&self.pool)
        .await
        .map_err(|_| PubSubError::new("could not purge Postgres presence entries"))?;
        Ok(())
    }
}

/// Guard for PostgreSQL presence; call `untrack` for deterministic cleanup.
pub struct PostgresPresenceGuard {
    presence: PostgresPresence,
    topic: String,
    member: PresenceMember,
    active: bool,
}

impl PostgresPresenceGuard {
    /// Remove presence metadata and publish a leave diff.
    pub async fn untrack(mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let _ = self.presence.remove(&self.topic, &self.member).await;
    }
}

impl Drop for PostgresPresenceGuard {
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

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn expiry_unix(ttl: Duration) -> i64 {
    unix_now().saturating_add(ttl.as_secs().max(1) as i64)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn postgres_presence_is_shared_between_instances_when_url_is_available() {
        let Ok(url) = std::env::var("RUSTIFY_TEST_POSTGRES_URL") else {
            return;
        };
        let prefix = format!("presence_{}", std::process::id());
        let first = PostgresPresence::connect(&url, &prefix, Duration::from_secs(30))
            .await
            .expect("first");
        let second = PostgresPresence::connect(&url, &prefix, Duration::from_secs(30))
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
