//! Public webhook endpoints, secrets, deliveries, and events.

use std::fmt;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::Value;

macro_rules! id_type {
    (
        $(#[$meta:meta])*
        $name:ident,
        $prefix:literal
    ) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Generate a new random identity.
            pub fn generate() -> Self {
                Self(format!(concat!($prefix, "{}"), uuid::Uuid::new_v4()))
            }

            /// Borrow the identity as a string.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

id_type!(
    /// Stable identity of a webhook endpoint.
    EndpointId,
    "wh_ep_"
);

id_type!(
    /// Stable identity of a stored signing secret.
    SecretKeyId,
    "wh_sk_"
);

id_type!(
    /// Stable identity of a webhook delivery record.
    DeliveryId,
    "wh_dlv_"
);

/// A customer webhook subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookEndpoint {
    /// Endpoint identity.
    pub id: EndpointId,
    /// Application owner that receives the subscribed events.
    pub owner_id: String,
    /// HTTP(S) receiver URL.
    pub url: String,
    /// Subscribed topics; `"*"` subscribes to every topic.
    pub subscribed_topics: Vec<String>,
    /// Operator intent. The endpoint is deliverable only when this is `true`
    /// and [`WebhookEndpoint::disabled_at`] is `None`.
    pub active: bool,
    /// Signing-key ring. The first key signs deliveries; the second key is the
    /// previous key while it remains inside its rotation grace period.
    pub secret_keys: Vec<SecretKeyId>,
    /// Consecutive failed delivery attempts since the last success.
    pub consecutive_failures: u32,
    /// Set when the endpoint is manually or automatically disabled.
    pub disabled_at: Option<SystemTime>,
    /// Why the endpoint was disabled; auto-disabled endpoints carry
    /// [`crate::AUTO_DISABLED_REASON`].
    pub disabled_reason: Option<String>,
    /// Creation time.
    pub created_at: SystemTime,
    /// Last metadata change.
    pub updated_at: SystemTime,
}

impl WebhookEndpoint {
    /// Whether the endpoint should receive deliveries.
    pub fn is_enabled(&self) -> bool {
        self.active && self.disabled_at.is_none()
    }

    /// Whether this endpoint subscribes to `topic`.
    pub fn is_subscribed_to(&self, topic: &str) -> bool {
        self.subscribed_topics
            .iter()
            .any(|subscribed| subscribed == "*" || subscribed == topic)
    }

    /// Current signing key id, when one is configured.
    pub fn current_secret_id(&self) -> Option<&SecretKeyId> {
        self.secret_keys.first()
    }

    /// Previous signing key id kept for a rotation grace period.
    pub fn previous_secret_id(&self) -> Option<&SecretKeyId> {
        self.secret_keys.get(1)
    }
}

/// A signing secret stored for an endpoint.
///
/// The raw secret material is intentionally available on this type because it
/// must be kept for signing, but `Debug` redacts it. Creation and rotation
/// return the raw material once; query APIs only expose key ids. Persistent
/// stores must protect the secret column and must never log this value.
/// `MemoryWebhookStore` and `SqlxWebhookStore` can optionally encrypt signing
/// secrets at rest with [`crate::SecretCipher`] or
/// [`crate::WebhookSecretKeyRing`]; this field always contains plaintext when
/// returned through the store API. Stores configured without a cipher keep the
/// Keldstone 1.0 raw behavior.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookSecret {
    /// Stable key identity sent in `x-keldstone-key-id`.
    pub key_id: SecretKeyId,
    /// Raw HMAC key material. Returned once at creation/rotation; redacted
    /// from `Debug`. Stores configured with a cipher persist an authenticated
    /// envelope but return plaintext here after decryption.
    pub secret: String,
    /// Creation time.
    pub created_at: SystemTime,
    /// When this key stops being usable after rotation.
    pub retired_at: Option<SystemTime>,
    /// When this key was explicitly revoked.
    pub revoked_at: Option<SystemTime>,
}

impl WebhookSecret {
    /// Whether the key may sign or verify at `now`.
    pub fn is_usable_at(&self, now: SystemTime) -> bool {
        self.revoked_at.is_none() && self.retired_at.is_none_or(|retired| now < retired)
    }

    /// Raw key material used as the HMAC key.
    pub fn secret_bytes(&self) -> &[u8] {
        self.secret.as_bytes()
    }
}

impl fmt::Debug for WebhookSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookSecret")
            .field("key_id", &self.key_id)
            .field("secret", &"<redacted>")
            .field("created_at", &self.created_at)
            .field("retired_at", &self.retired_at)
            .field("revoked_at", &self.revoked_at)
            .finish()
    }
}

/// Lifecycle state of a delivery record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    /// Created and waiting for the first job attempt.
    Queued,
    /// A failed attempt is waiting for the jobs backend to retry it.
    Failed,
    /// A delivery attempt returned a success status.
    Succeeded,
    /// Retries are exhausted, the endpoint was disabled, or the endpoint was
    /// removed. The delivery will not be sent again automatically.
    DeadLettered,
}

impl DeliveryStatus {
    /// Lowercase wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Failed => "failed",
            Self::Succeeded => "succeeded",
            Self::DeadLettered => "dead_lettered",
        }
    }

    /// Whether no further automatic attempt will be made.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::DeadLettered)
    }
}

impl fmt::Display for DeliveryStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One event delivery to one endpoint.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct WebhookDelivery {
    /// Delivery identity.
    pub id: DeliveryId,
    /// Target endpoint.
    pub endpoint_id: EndpointId,
    /// Caller event identity, also sent as the body `id`.
    pub event_id: String,
    /// Event topic.
    pub topic: String,
    /// Bounded event payload stored for retries. Redacted from `Debug`.
    pub payload: Value,
    /// Current lifecycle state.
    pub status: DeliveryStatus,
    /// Number of attempts started (not only failed attempts).
    pub attempts: u32,
    /// HTTP status of the latest attempt, when one was available.
    pub last_status_code: Option<u16>,
    /// Bounded safe error from the latest failed attempt.
    pub last_error: Option<String>,
    /// The jobs-backed delivery job, when it was enqueued.
    pub job_id: Option<keldstone_jobs::JobId>,
    /// Creation time.
    pub created_at: SystemTime,
    /// Last state change.
    pub updated_at: SystemTime,
    /// Success or dead-letter time.
    pub completed_at: Option<SystemTime>,
}

impl WebhookDelivery {
    /// Whether no further automatic attempt will be made.
    pub fn is_terminal(&self) -> bool {
        self.status.is_terminal()
    }
}

impl fmt::Debug for WebhookDelivery {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookDelivery")
            .field("id", &self.id)
            .field("endpoint_id", &self.endpoint_id)
            .field("event_id", &self.event_id)
            .field("topic", &self.topic)
            .field("payload", &"<redacted>")
            .field("status", &self.status)
            .field("attempts", &self.attempts)
            .field("last_status_code", &self.last_status_code)
            .field("last_error", &self.last_error)
            .field("job_id", &self.job_id)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .field("completed_at", &self.completed_at)
            .finish()
    }
}

/// Input for creating an endpoint.
#[derive(Debug, Clone)]
pub struct NewWebhookEndpoint {
    /// Owner receiving the events.
    pub owner_id: String,
    /// HTTP(S) receiver URL.
    pub url: String,
    /// Topics to subscribe to; `"*"` subscribes to all topics.
    pub subscribed_topics: Vec<String>,
}

impl NewWebhookEndpoint {
    /// Create endpoint input.
    pub fn new(
        owner_id: impl Into<String>,
        url: impl Into<String>,
        subscribed_topics: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            owner_id: owner_id.into(),
            url: url.into(),
            subscribed_topics: subscribed_topics.into_iter().map(Into::into).collect(),
        }
    }
}

/// Endpoint creation result containing the raw secret returned exactly once.
#[derive(Debug, Clone)]
pub struct CreatedWebhookEndpoint {
    /// Stored endpoint.
    pub endpoint: WebhookEndpoint,
    /// Initial signing secret. Its raw material is only returned here.
    pub secret: WebhookSecret,
}

/// Mutable endpoint metadata.
#[derive(Debug, Clone, Default)]
pub struct WebhookEndpointUpdate {
    /// Replacement receiver URL.
    pub url: Option<String>,
    /// Replacement topic subscriptions.
    pub subscribed_topics: Option<Vec<String>>,
    /// Enable or disable the endpoint. Enabling clears an automatic or manual
    /// disable and resets the failure counter.
    pub active: Option<bool>,
}

impl WebhookEndpointUpdate {
    /// Set a replacement URL.
    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// Set replacement topic subscriptions.
    pub fn subscribed_topics(
        mut self,
        topics: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.subscribed_topics = Some(topics.into_iter().map(Into::into).collect());
        self
    }

    /// Enable or disable the endpoint.
    pub fn active(mut self, active: bool) -> Self {
        self.active = Some(active);
        self
    }
}

/// A domain event to deliver to matching active endpoints.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct WebhookEvent {
    /// Caller event identity. Generated by [`WebhookEvent::new`] when not
    /// supplied with [`WebhookEvent::with_id`].
    pub id: String,
    /// Owner whose endpoints may receive the event.
    pub owner_id: String,
    /// Event topic matched against endpoint subscriptions.
    pub topic: String,
    /// Event payload. Redacted from `Debug`.
    pub payload: Value,
}

impl WebhookEvent {
    /// Create an event with a generated `evt_` identity.
    pub fn new(
        owner_id: impl Into<String>,
        topic: impl Into<String>,
        payload: impl Into<Value>,
    ) -> Self {
        Self {
            id: format!("evt_{}", uuid::Uuid::new_v4()),
            owner_id: owner_id.into(),
            topic: topic.into(),
            payload: payload.into(),
        }
    }

    /// Override the generated event identity.
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }
}

impl fmt::Debug for WebhookEvent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookEvent")
            .field("id", &self.id)
            .field("owner_id", &self.owner_id)
            .field("topic", &self.topic)
            .field("payload", &"<redacted>")
            .finish()
    }
}
