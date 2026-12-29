//! Local presence tracking with TTL and join/leave diffs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde_json::Value;
use tokio::sync::mpsc;

use crate::error::{PubSubError, PubSubResult};

#[derive(Clone)]
struct PresenceState {
    entries: Arc<Mutex<HashMap<String, HashMap<String, Entry>>>>,
    subscribers: Arc<Mutex<HashMap<String, Vec<mpsc::Sender<PresenceDiff>>>>>,
    ttl: Duration,
}

#[derive(Clone)]
struct Entry {
    key: String,
    connection_id: String,
    metadata: Value,
    expires_at: SystemTime,
}

/// One presence connection metadata item.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PresenceMember {
    /// Presence key (often a user or resource id).
    pub key: String,
    /// Connection that registered this metadata.
    pub connection_id: String,
    /// JSON metadata.
    pub metadata: Value,
}

/// Presence join/leave delta.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PresenceDiff {
    /// Topic.
    pub topic: String,
    /// Members that joined.
    pub joins: Vec<PresenceMember>,
    /// Members that left.
    pub leaves: Vec<PresenceMember>,
}

/// Presence tracker.
#[derive(Clone)]
pub struct Presence {
    state: PresenceState,
}

impl Presence {
    /// Create a local presence tracker with a 30-second TTL.
    pub fn local() -> Self {
        Self {
            state: PresenceState {
                entries: Arc::new(Mutex::new(HashMap::new())),
                subscribers: Arc::new(Mutex::new(HashMap::new())),
                ttl: Duration::from_secs(30),
            },
        }
    }

    /// Set the entry TTL.
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.state.ttl = ttl.max(Duration::from_millis(1));
        self
    }

    /// Register presence metadata for a topic/key. Drop the guard or call
    /// `untrack` to publish a leave immediately.
    pub fn track(
        &self,
        topic: impl Into<String>,
        key: impl Into<String>,
        metadata: Value,
    ) -> PubSubResult<PresenceGuard> {
        let topic = topic.into();
        let key = key.into();
        if topic.trim().is_empty() || key.trim().is_empty() {
            return Err(PubSubError::new("presence topic and key must not be empty"));
        }
        self.purge_expired(&topic);
        let connection_id = uuid::Uuid::new_v4().to_string();
        let member = PresenceMember {
            key: key.clone(),
            connection_id: connection_id.clone(),
            metadata: metadata.clone(),
        };
        let mut entries = self
            .state
            .entries
            .lock()
            .map_err(|_| PubSubError::new("presence lock poisoned"))?;
        entries.entry(topic.clone()).or_default().insert(
            connection_id.clone(),
            Entry {
                key: key.clone(),
                connection_id: connection_id.clone(),
                metadata,
                expires_at: SystemTime::now() + self.state.ttl,
            },
        );
        drop(entries);
        self.broadcast(PresenceDiff {
            topic: topic.clone(),
            joins: vec![member],
            leaves: Vec::new(),
        });
        Ok(PresenceGuard {
            state: self.state.clone(),
            topic,
            key,
            connection_id,
            active: true,
        })
    }

    /// List unexpired members for a topic.
    pub fn list(&self, topic: &str) -> Vec<PresenceMember> {
        self.purge_expired(topic);
        self.state
            .entries
            .lock()
            .ok()
            .and_then(|entries| entries.get(topic).cloned())
            .map(|entries| {
                entries
                    .values()
                    .map(|entry| PresenceMember {
                        key: entry.key.clone(),
                        connection_id: entry.connection_id.clone(),
                        metadata: entry.metadata.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Subscribe to join/leave diffs for a topic.
    pub fn subscribe(&self, topic: &str) -> PubSubResult<mpsc::Receiver<PresenceDiff>> {
        let (sender, receiver) = mpsc::channel(256);
        let mut subscribers = self
            .state
            .subscribers
            .lock()
            .map_err(|_| PubSubError::new("presence lock poisoned"))?;
        let topic_subscribers = subscribers.entry(topic.to_owned()).or_default();
        if topic_subscribers.len() >= 10_000 {
            return Err(PubSubError::new("presence subscriber limit reached"));
        }
        topic_subscribers.push(sender);
        Ok(receiver)
    }

    fn broadcast(&self, diff: PresenceDiff) {
        if let Ok(mut subscribers) = self.state.subscribers.lock()
            && let Some(topic_subscribers) = subscribers.get_mut(&diff.topic)
        {
            topic_subscribers.retain(|sender| sender.try_send(diff.clone()).is_ok());
            if topic_subscribers.is_empty() {
                subscribers.remove(&diff.topic);
            }
        }
    }

    fn purge_expired(&self, topic: &str) {
        let now = SystemTime::now();
        if let Ok(mut entries) = self.state.entries.lock()
            && let Some(topic_entries) = entries.get_mut(topic)
        {
            topic_entries.retain(|_, entry| entry.expires_at > now);
            if topic_entries.is_empty() {
                entries.remove(topic);
            }
        }
    }
}

/// Guard that removes presence metadata on drop.
pub struct PresenceGuard {
    state: PresenceState,
    topic: String,
    key: String,
    connection_id: String,
    active: bool,
}

impl PresenceGuard {
    /// Explicitly untrack, idempotent with drop.
    pub fn untrack(mut self) {
        self.remove();
        self.active = false;
    }

    fn remove(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let removed = self.state.entries.lock().ok().and_then(|mut entries| {
            entries
                .get_mut(&self.topic)
                .and_then(|topic| topic.remove(&self.connection_id))
                .map(|entry| PresenceMember {
                    key: self.key.clone(),
                    connection_id: entry.connection_id,
                    metadata: entry.metadata,
                })
        });
        if let Some(member) = removed {
            let presence = Presence {
                state: self.state.clone(),
            };
            presence.broadcast(PresenceDiff {
                topic: self.topic.clone(),
                joins: Vec::new(),
                leaves: vec![member],
            });
        }
    }
}

impl Drop for PresenceGuard {
    fn drop(&mut self) {
        self.remove();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn track_list_and_guard_remove_emit_diffs() {
        let presence = Presence::local();
        let mut diffs = presence.subscribe("room").expect("subscribe");
        let guard = presence
            .track("room", "alice", json!({"status": "online"}))
            .expect("track");
        let diff = diffs.try_recv().expect("join diff");
        assert_eq!(diff.joins.len(), 1);
        assert_eq!(diff.joins[0].key, "alice");
        assert_eq!(presence.list("room").len(), 1);
        guard.untrack();
        let diff = diffs.try_recv().expect("leave diff");
        assert_eq!(diff.leaves.len(), 1);
        assert!(presence.list("room").is_empty());
    }
}
