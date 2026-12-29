//! Webhook endpoint management, secret rotation, and event dispatch.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use keldstone_clock::{Clock, SystemClock};
use keldstone_http_client::{HttpClient, RetryPolicy};
use keldstone_jobs::{JobClient, JobOptions};

use crate::config::{USER_AGENT, WebhookConfig};
use crate::crypto::{EncryptionKeyRingMetadata, SecretRewrapOutcome, SecretRewrapReport};
use crate::delivery::WebhookDeliveryJob;
use crate::error::{WebhookError, WebhookResult};
use crate::model::{
    CreatedWebhookEndpoint, DeliveryId, DeliveryStatus, EndpointId, NewWebhookEndpoint,
    SecretKeyId, WebhookDelivery, WebhookEndpoint, WebhookEndpointUpdate, WebhookEvent,
    WebhookSecret,
};
use crate::retention::{DeliveryRetentionPolicy, DeliveryRetentionReport};
use crate::store::{
    DeliveryFilter, EndpointFilter, MemoryWebhookStore, SecretRevocation, SecretRotation,
    WebhookStore,
};

const MAX_IDENTIFIER_BYTES: usize = 200;
const MAX_URL_BYTES: usize = 2048;
const MAX_TOPIC_BYTES: usize = 200;
const MAX_TOPICS: usize = 100;
const MAX_EVENT_ID_BYTES: usize = 128;

/// Manages webhook endpoints and secrets, and enqueues delivery jobs.
///
/// The dispatcher is cheap to clone and safe to share across tasks. It never
/// performs outbound network I/O in [`WebhookDispatcher::dispatch`]; only the
/// jobs worker does, one request per job attempt.
#[derive(Clone)]
pub struct WebhookDispatcher {
    pub(crate) store: Arc<dyn WebhookStore>,
    pub(crate) jobs: JobClient,
    pub(crate) http: HttpClient,
    pub(crate) config: WebhookConfig,
    pub(crate) clock: Arc<dyn Clock>,
}

impl fmt::Debug for WebhookDispatcher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookDispatcher")
            .field("queue", &self.config.queue)
            .field("max_attempts", &self.config.max_attempts)
            .field(
                "max_consecutive_failures",
                &self.config.max_consecutive_failures,
            )
            .finish_non_exhaustive()
    }
}

impl WebhookDispatcher {
    /// Create a dispatcher around a caller-owned store implementation.
    pub fn new(
        store: impl WebhookStore,
        jobs: JobClient,
        config: WebhookConfig,
    ) -> WebhookResult<Self> {
        Self::from_shared(Arc::new(store), jobs, config)
    }

    /// Create a dispatcher around an already shared store.
    pub fn from_shared(
        store: Arc<dyn WebhookStore>,
        jobs: JobClient,
        config: WebhookConfig,
    ) -> WebhookResult<Self> {
        let config = config.normalized();
        if config.queue.trim().is_empty() {
            return Err(WebhookError::Invalid(
                "webhook delivery job queue must not be empty",
            ));
        }
        let http = HttpClient::builder()
            .url_policy(config.url_policy.clone())
            .timeout(config.request_timeout)
            .connect_timeout(config.connect_timeout)
            .max_response_bytes(config.max_response_bytes)
            .retry(RetryPolicy::none())
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| WebhookError::Invalid("webhook HTTP client could not be initialized"))?;
        Ok(Self {
            store,
            jobs,
            http,
            config,
            clock: Arc::new(SystemClock::new()),
        })
    }

    /// Create a dispatcher backed by an in-memory store and default config.
    pub fn memory(jobs: JobClient) -> WebhookResult<Self> {
        Self::new(MemoryWebhookStore::new(), jobs, WebhookConfig::default())
    }

    /// Create a dispatcher backed by an in-memory store with explicit config.
    pub fn memory_with_config(jobs: JobClient, config: WebhookConfig) -> WebhookResult<Self> {
        Self::new(MemoryWebhookStore::new(), jobs, config)
    }

    /// Replace the clock used for timestamps, rotation grace, and counters.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The jobs client used for delivery jobs. Use it to build a worker with
    /// [`WebhookDispatcher::register_worker`].
    pub fn job_client(&self) -> &JobClient {
        &self.jobs
    }

    /// Effective dispatcher configuration.
    pub fn config(&self) -> &WebhookConfig {
        &self.config
    }

    /// Safe metadata for the store's signing-secret encryption key ring.
    ///
    /// Returns `None` when the store has no encryption layer configured. This
    /// value contains key identifiers and lifecycle states only; it never
    /// contains keys, signing secrets, ciphertext, or nonces.
    pub fn secret_encryption_metadata(&self) -> Option<EncryptionKeyRingMetadata> {
        self.store.secret_encryption_metadata()
    }

    /// Re-encrypt one stored signing secret with the store's active encryption
    /// key.
    ///
    /// Requires a store that supports signing-secret encryption. Legacy
    /// plaintext rows require explicit legacy plaintext mode; new writes and
    /// rotations are always encrypted when a key ring is configured. The
    /// operation does not change the signing secret's plaintext value or key
    /// id. Custom stores that do not implement encryption return a safe
    /// unsupported error.
    pub async fn rewrap_secret(&self, key_id: &SecretKeyId) -> WebhookResult<SecretRewrapOutcome> {
        self.store.rewrap_secret(key_id).await
    }

    /// Re-encrypt every stored signing secret with the store's active
    /// encryption key.
    ///
    /// Per-secret failures are returned in the report so operators can see
    /// rows encrypted by an unknown or retired key. Rewrapping does not change
    /// signing key ids or plaintext values. Custom stores that do not implement
    /// encryption return a safe unsupported error.
    pub async fn rewrap_secrets(&self) -> WebhookResult<SecretRewrapReport> {
        self.store.rewrap_secrets().await
    }

    /// Create an endpoint and its initial signing secret. The raw secret is
    /// returned only in this result.
    pub async fn create_endpoint(
        &self,
        input: NewWebhookEndpoint,
    ) -> WebhookResult<CreatedWebhookEndpoint> {
        validate_identifier(
            &input.owner_id,
            MAX_IDENTIFIER_BYTES,
            "webhook endpoint owner id must not be empty",
            "webhook endpoint owner id is invalid",
        )?;
        validate_url(&input.url)?;
        validate_topics(&input.subscribed_topics)?;

        let now = self.clock.now();
        let secret = self.new_secret(now);
        let endpoint = WebhookEndpoint {
            id: EndpointId::generate(),
            owner_id: input.owner_id,
            url: input.url,
            subscribed_topics: input.subscribed_topics,
            active: true,
            secret_keys: vec![secret.key_id.clone()],
            consecutive_failures: 0,
            disabled_at: None,
            disabled_reason: None,
            created_at: now,
            updated_at: now,
        };
        self.store.insert_secret(secret.clone()).await?;
        if let Err(error) = self.store.insert_endpoint(endpoint.clone()).await {
            let _ = self.store.delete_secret(&secret.key_id).await;
            return Err(error);
        }
        Ok(CreatedWebhookEndpoint { endpoint, secret })
    }

    /// Fetch one endpoint.
    pub async fn endpoint(&self, id: &EndpointId) -> WebhookResult<Option<WebhookEndpoint>> {
        self.store.get_endpoint(id).await
    }

    /// List endpoints matching a filter.
    pub async fn endpoints(&self, filter: EndpointFilter) -> WebhookResult<Vec<WebhookEndpoint>> {
        self.store.list_endpoints(filter).await
    }

    /// Update endpoint URL, subscriptions, or active state. Enabling an
    /// endpoint clears its disabled state and resets the failure counter.
    pub async fn update_endpoint(
        &self,
        id: &EndpointId,
        update: WebhookEndpointUpdate,
    ) -> WebhookResult<WebhookEndpoint> {
        let mut endpoint = self
            .store
            .get_endpoint(id)
            .await?
            .ok_or(WebhookError::NotFound)?;
        let now = self.clock.now();
        if let Some(url) = update.url {
            validate_url(&url)?;
            endpoint.url = url;
        }
        if let Some(topics) = update.subscribed_topics {
            validate_topics(&topics)?;
            endpoint.subscribed_topics = topics;
        }
        if let Some(active) = update.active {
            if active {
                if !endpoint.is_enabled() {
                    endpoint.consecutive_failures = 0;
                }
                endpoint.active = true;
                endpoint.disabled_at = None;
                endpoint.disabled_reason = None;
            } else {
                endpoint.active = false;
                endpoint.disabled_at = Some(now);
                endpoint.disabled_reason = None;
            }
        }
        endpoint.updated_at = now;
        self.store.update_endpoint(endpoint.clone()).await?;
        Ok(endpoint)
    }

    /// Enable or disable an endpoint.
    pub async fn set_endpoint_active(
        &self,
        id: &EndpointId,
        active: bool,
    ) -> WebhookResult<WebhookEndpoint> {
        self.update_endpoint(id, WebhookEndpointUpdate::default().active(active))
            .await
    }

    /// Delete an endpoint and its signing secrets.
    ///
    /// Delivery history is intentionally kept. Queued deliveries dead-letter
    /// when the worker sees the endpoint is gone. The retained rows remain
    /// eligible for [`WebhookDispatcher::purge_deliveries`]; a policy scoped
    /// with [`DeliveryRetentionPolicy::endpoint`] still matches this endpoint
    /// id after deletion. Deletion never cascades to delivery rows and never
    /// removes a queued or retrying delivery.
    pub async fn delete_endpoint(&self, id: &EndpointId) -> WebhookResult<()> {
        let endpoint = self
            .store
            .get_endpoint(id)
            .await?
            .ok_or(WebhookError::NotFound)?;
        self.store.delete_endpoint(id).await?;
        for key_id in &endpoint.secret_keys {
            self.store.delete_secret(key_id).await?;
        }
        Ok(())
    }

    /// Rotate the endpoint's current signing secret using the configured
    /// grace period. Returns the new raw secret once.
    pub async fn rotate_secret(&self, id: &EndpointId) -> WebhookResult<WebhookSecret> {
        self.rotate_secret_with_grace(id, self.config.secret_grace)
            .await
    }

    /// Rotate the endpoint's current signing secret with an explicit grace
    /// period. The previous current secret becomes the second key and remains
    /// usable (and dual-signs deliveries) until its grace period ends.
    pub async fn rotate_secret_with_grace(
        &self,
        id: &EndpointId,
        grace: Duration,
    ) -> WebhookResult<WebhookSecret> {
        let endpoint = self
            .store
            .get_endpoint(id)
            .await?
            .ok_or(WebhookError::NotFound)?;
        let now = self.clock.now();
        let new_secret = self.new_secret(now);
        let expected_current = endpoint.current_secret_id().cloned();
        // The store commits the new secret, key ring, and old-key retirement
        // atomically, so a failed rotation never leaves a live secret the
        // caller did not receive.
        self.store
            .rotate_endpoint_secret(SecretRotation {
                endpoint_id: endpoint.id,
                expected_current,
                new_secret: new_secret.clone(),
                grace,
                now,
            })
            .await?;
        Ok(new_secret)
    }

    /// Immediately revoke a previous (non-current) signing secret and remove
    /// it from the endpoint's key ring. Revoking the current secret is
    /// rejected; rotate first so there is a replacement.
    pub async fn revoke_secret(&self, id: &EndpointId, key_id: &SecretKeyId) -> WebhookResult<()> {
        let endpoint = self
            .store
            .get_endpoint(id)
            .await?
            .ok_or(WebhookError::NotFound)?;
        if endpoint.current_secret_id() == Some(key_id) {
            return Err(WebhookError::Invalid(
                "cannot revoke the current webhook signing secret; rotate it first",
            ));
        }
        if !endpoint.secret_keys.iter().any(|key| key == key_id) {
            return Err(WebhookError::NotFound);
        }
        let now = self.clock.now();
        self.store
            .revoke_endpoint_secret(SecretRevocation {
                endpoint_id: endpoint.id,
                key_id: key_id.clone(),
                now,
            })
            .await?;
        Ok(())
    }

    /// Enqueue a domain event to matching active endpoints as delivery jobs.
    ///
    /// The event payload is stored in each delivery record and bounded by
    /// [`WebhookConfig::max_payload_bytes`]. Only the delivery id is placed in
    /// the jobs queue. Returns the created delivery ids; no network I/O is
    /// performed here.
    pub async fn dispatch(&self, event: WebhookEvent) -> WebhookResult<Vec<DeliveryId>> {
        validate_identifier(
            &event.id,
            MAX_EVENT_ID_BYTES,
            "webhook event id must not be empty",
            "webhook event id is invalid",
        )?;
        validate_identifier(
            &event.owner_id,
            MAX_IDENTIFIER_BYTES,
            "webhook event owner id must not be empty",
            "webhook event owner id is invalid",
        )?;
        validate_identifier(
            &event.topic,
            MAX_TOPIC_BYTES,
            "webhook event topic must not be empty",
            "webhook event topic is invalid",
        )?;
        let payload_bytes = serde_json::to_vec(&event.payload)
            .map_err(|_| WebhookError::Invalid("webhook event payload could not be serialized"))?
            .len();
        if payload_bytes > self.config.max_payload_bytes {
            return Err(WebhookError::PayloadTooLarge {
                limit: self.config.max_payload_bytes,
            });
        }

        let endpoints = self
            .store
            .list_endpoints(EndpointFilter {
                owner_id: Some(event.owner_id.clone()),
                active_only: true,
                topic: Some(event.topic.clone()),
                limit: None,
            })
            .await?;
        let mut delivery_ids = Vec::with_capacity(endpoints.len());
        for endpoint in endpoints {
            // Defensive re-check for store implementations that ignore filter
            // fields; owner isolation is critical.
            if endpoint.owner_id != event.owner_id
                || !endpoint.is_enabled()
                || !endpoint.is_subscribed_to(&event.topic)
            {
                continue;
            }
            let now = self.clock.now();
            let delivery = WebhookDelivery {
                id: DeliveryId::generate(),
                endpoint_id: endpoint.id,
                event_id: event.id.clone(),
                topic: event.topic.clone(),
                payload: event.payload.clone(),
                status: DeliveryStatus::Queued,
                attempts: 0,
                last_status_code: None,
                last_error: None,
                job_id: None,
                created_at: now,
                updated_at: now,
                completed_at: None,
            };
            self.store.insert_delivery(delivery.clone()).await?;
            let options = JobOptions {
                queue: self.config.queue.clone(),
                max_attempts: self.config.max_attempts,
                retry_backoff: self.config.retry_backoff,
                ..JobOptions::default()
            };
            let job_id = match self
                .jobs
                .enqueue_with_options(
                    WebhookDeliveryJob {
                        delivery_id: delivery.id.clone(),
                    },
                    options,
                )
                .await
            {
                Ok(job_id) => job_id,
                Err(error) => {
                    let mut failed = delivery;
                    failed.status = DeliveryStatus::DeadLettered;
                    failed.last_error =
                        Some("webhook delivery job could not be enqueued".to_owned());
                    failed.updated_at = self.clock.now();
                    failed.completed_at = Some(failed.updated_at);
                    let _ = self.store.update_delivery(failed).await;
                    return Err(error.into());
                }
            };
            let mut with_job = delivery;
            with_job.job_id = Some(job_id);
            with_job.updated_at = self.clock.now();
            delivery_ids.push(with_job.id.clone());
            self.store.update_delivery(with_job).await?;
        }
        Ok(delivery_ids)
    }

    /// Fetch one delivery record.
    pub async fn delivery(&self, id: &DeliveryId) -> WebhookResult<Option<WebhookDelivery>> {
        self.store.get_delivery(id).await
    }

    /// List delivery records matching a filter.
    pub async fn deliveries(&self, filter: DeliveryFilter) -> WebhookResult<Vec<WebhookDelivery>> {
        self.store.list_deliveries(filter).await
    }

    /// Redeliver a terminal, dead-lettered delivery as a new delivery record.
    ///
    /// # Semantics
    ///
    /// Redelivery always creates a **new** [`DeliveryId`] and leaves the
    /// original terminal record untouched, so delivery history is preserved.
    /// The new record copies the original endpoint, event id, topic, and
    /// payload, starts with `attempts = 0`, and is queued with the dispatcher's
    /// configured `max_attempts`, `retry_backoff`, and queue. It has no
    /// automatic link field in the 1.0 [`WebhookDelivery`] model; operators can
    /// correlate it by the shared event id, endpoint id, and creation time.
    ///
    /// Only deliveries in [`DeliveryStatus::DeadLettered`] are eligible.
    /// `succeeded` deliveries are rejected as invalid, and `queued` or
    /// `failed` (retrying) deliveries are rejected as still in flight. The
    /// endpoint must still exist and be enabled; a deleted or disabled endpoint
    /// is rejected before a new job is created.
    ///
    /// Redelivery never bypasses delivery policy. The new delivery is sent by
    /// the normal worker path using the endpoint's **current** URL and current
    /// signing secret (including any rotation grace key), the configured SSRF
    /// URL policy, the same response/payload bounds, and the same signing
    /// contract. Updating the endpoint URL or rotating its secret between the
    /// failed delivery and the redelivery changes what the redelivery uses.
    ///
    /// Exactly one job enqueue is attempted for this call. It uses the new
    /// delivery id as the jobs unique key, so the jobs backend cannot retain
    /// two active delivery jobs for the same new record. If enqueue fails, the
    /// new record is marked `dead_lettered` with a safe error message and the
    /// original job error is returned; the record is retained as history and
    /// the caller may start a new redelivery action later. No payload or
    /// signing secret is included in the error.
    ///
    /// This is an operator/application action, not an automatic retry.
    /// Concurrent calls are separate actions and each creates its own new
    /// delivery; callers that need request-level idempotency must provide it at
    /// their API boundary. See [`crate::WebhookAdminService`] for the
    /// owner-scoped admin wrapper with an authorization hook.
    ///
    /// # Preconditions
    ///
    /// Callers are responsible for authenticating and authorizing the
    /// operator for the endpoint's owner/tenant before calling this method.
    /// [`crate::WebhookAdminService::redeliver_delivery`] enforces an
    /// application-supplied authorization hook and ownership check.
    pub async fn redeliver_delivery(&self, id: &DeliveryId) -> WebhookResult<WebhookDelivery> {
        let original = self
            .store
            .get_delivery(id)
            .await?
            .ok_or(WebhookError::NotFound)?;
        match original.status {
            DeliveryStatus::DeadLettered => {}
            DeliveryStatus::Succeeded => {
                return Err(WebhookError::Invalid(
                    "only dead-lettered webhook deliveries can be redelivered",
                ));
            }
            DeliveryStatus::Queued | DeliveryStatus::Failed => {
                return Err(WebhookError::Conflict(
                    "webhook delivery is still in flight",
                ));
            }
        }
        let endpoint = self
            .store
            .get_endpoint(&original.endpoint_id)
            .await?
            .ok_or(WebhookError::NotFound)?;
        if !endpoint.is_enabled() {
            return Err(WebhookError::Conflict(
                "webhook endpoint is disabled; enable it before redelivering",
            ));
        }
        // Re-check the stored URL even though creation and updates validate it;
        // custom stores and migrated rows must not bypass the scheme/authority
        // rules. DNS/SSRF policy is enforced again by the worker attempt.
        validate_url(&endpoint.url)?;

        let now = self.clock.now();
        let delivery = WebhookDelivery {
            id: DeliveryId::generate(),
            endpoint_id: original.endpoint_id,
            event_id: original.event_id,
            topic: original.topic,
            payload: original.payload,
            status: DeliveryStatus::Queued,
            attempts: 0,
            last_status_code: None,
            last_error: None,
            job_id: None,
            created_at: now,
            updated_at: now,
            completed_at: None,
        };
        self.store.insert_delivery(delivery.clone()).await?;
        let options = JobOptions {
            queue: self.config.queue.clone(),
            max_attempts: self.config.max_attempts,
            retry_backoff: self.config.retry_backoff,
            unique_key: Some(format!("webhook-redelivery-{}", delivery.id.as_str())),
            ..JobOptions::default()
        };
        let job_id = match self
            .jobs
            .enqueue_with_options(
                WebhookDeliveryJob {
                    delivery_id: delivery.id.clone(),
                },
                options,
            )
            .await
        {
            Ok(job_id) => job_id,
            Err(error) => {
                let mut failed = delivery.clone();
                failed.status = DeliveryStatus::DeadLettered;
                failed.last_error = Some("webhook redelivery job could not be enqueued".to_owned());
                failed.updated_at = self.clock.now();
                failed.completed_at = Some(failed.updated_at);
                let _ = self.store.update_delivery(failed).await;
                return Err(error.into());
            }
        };
        let mut updated = delivery;
        updated.job_id = Some(job_id);
        updated.updated_at = self.clock.now();
        self.store.update_delivery(updated.clone()).await?;
        Ok(updated)
    }

    /// Explicitly purge terminal delivery records with a retention policy.
    ///
    /// Only `succeeded` and `dead_lettered` rows can be removed; `queued` and
    /// `failed` (retrying) rows are never purged. Endpoint deletion does not
    /// implicitly remove history, so this is the supported cleanup path. The
    /// default store implementation is in-memory; SQLx stores implement the
    /// same policy. Custom 1.0 stores inherit an unsupported error.
    ///
    /// The policy is authoritative: an empty policy removes nothing, and a
    /// per-call removal limit bounds the work. See
    /// [`DeliveryRetentionPolicy`] for rule ordering and defaults and
    /// [`DeliveryRetentionReport`] for the returned counts.
    pub async fn purge_deliveries(
        &self,
        policy: DeliveryRetentionPolicy,
    ) -> WebhookResult<DeliveryRetentionReport> {
        self.store.purge_deliveries(policy).await
    }

    /// Apply [`DeliveryRetentionPolicy::recommended`] using the dispatcher
    /// clock.
    ///
    /// With the default configuration this removes terminal deliveries older
    /// than 30 days and keeps at most 1,000 newest terminal deliveries per
    /// endpoint, bounded to 10,000 removals per call. The call remains
    /// explicit; nothing is purged automatically.
    pub async fn purge_deliveries_with_defaults(&self) -> WebhookResult<DeliveryRetentionReport> {
        self.purge_deliveries(DeliveryRetentionPolicy::recommended(self.clock.now()))
            .await
    }

    fn new_secret(&self, now: SystemTime) -> WebhookSecret {
        WebhookSecret {
            key_id: SecretKeyId::generate(),
            secret: format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            ),
            created_at: now,
            retired_at: None,
            revoked_at: None,
        }
    }
}

fn validate_identifier(
    value: &str,
    max_bytes: usize,
    empty_message: &'static str,
    invalid_message: &'static str,
) -> WebhookResult<()> {
    if value.trim().is_empty() {
        return Err(WebhookError::Invalid(empty_message));
    }
    if value.len() > max_bytes || value.chars().any(char::is_control) {
        return Err(WebhookError::Invalid(invalid_message));
    }
    Ok(())
}

fn validate_url(url: &str) -> WebhookResult<()> {
    if url.len() > MAX_URL_BYTES {
        return Err(WebhookError::Invalid("webhook endpoint URL is too long"));
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or(WebhookError::Invalid(
            "webhook endpoint URL must use http or https",
        ))?;
    if rest.is_empty()
        || url
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(WebhookError::Invalid("webhook endpoint URL is invalid"));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(WebhookError::Invalid("webhook endpoint URL is invalid"));
    }
    Ok(())
}

fn validate_topics(topics: &[String]) -> WebhookResult<()> {
    if topics.is_empty() {
        return Err(WebhookError::Invalid(
            "webhook endpoint must subscribe to at least one topic",
        ));
    }
    if topics.len() > MAX_TOPICS {
        return Err(WebhookError::Invalid(
            "webhook endpoint has too many subscribed topics",
        ));
    }
    for topic in topics {
        if topic.trim().is_empty() {
            return Err(WebhookError::Invalid("webhook topic must not be empty"));
        }
        if topic.len() > MAX_TOPIC_BYTES || topic.chars().any(char::is_control) {
            return Err(WebhookError::Invalid("webhook topic is invalid"));
        }
    }
    Ok(())
}
