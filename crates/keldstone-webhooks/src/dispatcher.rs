//! Webhook endpoint management, secret rotation, and event dispatch.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use keldstone_clock::{Clock, SystemClock};
use keldstone_http_client::{HttpClient, RetryPolicy};
use keldstone_jobs::{JobClient, JobOptions};
use url::Url;

use crate::config::{USER_AGENT, WebhookConfig};
use crate::crypto::{EncryptionKeyRingMetadata, SecretRewrapOutcome, SecretRewrapReport};
use crate::delivery::WebhookDeliveryJob;
use crate::error::{WebhookError, WebhookResult};
use crate::model::{
    CreatedWebhookEndpoint, DeliveryId, DeliveryStatus, EndpointId, NewWebhookEndpoint,
    SecretKeyId, WebhookDelivery, WebhookEndpoint, WebhookEndpointUpdate, WebhookEvent,
    WebhookSecret,
};
use crate::reconcile::{
    DEFAULT_DELIVERY_RECONCILIATION_LIMIT, DeliveryReconciliationReport,
    MAX_DELIVERY_RECONCILIATION_LIMIT,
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
    pub(crate) allow_insecure_http: bool,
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
            // A webhook URL is customer-controlled configuration. Redirects
            // could move a request to a different origin or scheme after the
            // endpoint URL and its HTTPS requirement were checked, so the
            // delivery client never follows them.
            .max_redirects(0)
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
            allow_insecure_http: false,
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

    /// Explicitly permit plaintext `http://` for non-loopback webhook
    /// destinations.
    ///
    /// HTTPS is required for every endpoint that is not a loopback host
    /// (`localhost`, `127.0.0.0/8`, `::1`, or an IPv4-mapped loopback address)
    /// unless this is explicitly enabled. Loopback HTTP remains available for
    /// local receivers and tests without this opt-in, subject to the separate
    /// [`WebhookConfig::url_policy`]. This flag never relaxes the URL policy:
    /// public HTTP endpoints still need a policy that permits the destination,
    /// and webhook deliveries never follow redirects.
    ///
    /// Keep this disabled unless the application owns or trusts every
    /// destination an endpoint can name; customer-supplied HTTP URLs expose
    /// delivery payloads and signatures to network observers. The opt-in
    /// applies to endpoint creation, updates, redelivery, and the send-time
    /// revalidation performed by the worker, because all of them use this
    /// dispatcher. It is not part of [`WebhookConfig`], so adding it is
    /// source-compatible with existing exhaustive `WebhookConfig` literals.
    pub fn allow_insecure_http(mut self, allow: bool) -> Self {
        self.allow_insecure_http = allow;
        self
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
        validate_url(&input.url, self.allow_insecure_http)?;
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
        // The built-in stores commit the endpoint and its initial secret
        // together; custom stores inherit a best-effort fallback that cleans
        // up the secret if the endpoint insert fails.
        self.store
            .insert_endpoint_with_secret(endpoint.clone(), secret.clone())
            .await?;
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
            validate_url(&url, self.allow_insecure_http)?;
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
        self.store
            .delete_endpoint_with_secrets(&endpoint.id, &endpoint.secret_keys)
            .await?;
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
            let options = self.delivery_job_options(&delivery.id);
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
            // Record the link with a compare-and-set that leaves delivery
            // progress untouched. A fast worker may already have completed
            // the delivery; writing back the whole queued record would
            // resurrect it (and make it permanently stuck, because it would
            // have a job id and could not be reconciled or redelivered).
            self.store
                .record_delivery_job(&delivery.id, &job_id, self.clock.now())
                .await?;
            delivery_ids.push(delivery.id);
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
        validate_url(&endpoint.url, self.allow_insecure_http)?;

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
        let options = self.delivery_job_options(&delivery.id);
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
        self.store
            .record_delivery_job(&delivery.id, &job_id, self.clock.now())
            .await?;
        // The link was recorded unless another actor already completed the
        // delivery or recorded a job id. Return the current stored state.
        self.store
            .get_delivery(&delivery.id)
            .await?
            .ok_or(WebhookError::NotFound)
    }

    /// Re-enqueue non-terminal deliveries that have no recorded job id.
    ///
    /// `dispatch` and `redeliver_delivery` insert the delivery record before
    /// they can record the id of the job that will deliver it. Cancellation or
    /// a disconnect between those two steps, an enqueue failure whose
    /// dead-letter update is also lost, or a failed job-id update can leave a
    /// `queued` (or retrying `failed`) row with `job_id = None`. Such a row is
    /// never retried by the jobs backend and cannot be redelivered because it
    /// still looks in flight. This method is the recovery path for that window.
    ///
    /// One call examines at most `limit` eligible deliveries, clamped to
    /// `1..=MAX_DELIVERY_RECONCILIATION_LIMIT`, oldest first. For each row it
    /// re-enqueues a [`WebhookDeliveryJob`] using the delivery id as the jobs
    /// unique key and records the returned job id. Enqueue or store failures
    /// leave the row eligible for a later call and are counted in the report;
    /// they do not abort recovery of the remaining rows. Terminal deliveries
    /// (`succeeded`, `dead_lettered`) are never selected or changed.
    ///
    /// The operation is idempotent for the in-memory, SQLite, PostgreSQL, and
    /// Redis jobs backends, and best-effort on MySQL, whose unique-key check is
    /// not enforced atomically: an already-active job is reused instead of
    /// creating another one, while a concurrent pair of sweeps on that backend
    /// can still enqueue two jobs for one delivery. Delivery remains
    /// at-least-once, so receivers must deduplicate by event id. Reconciliation
    /// is explicit, like retention: call it from the application's maintenance
    /// loop or after a restart. It is not a background scheduler and it does
    /// not inspect jobs that already have a recorded job id (for example a job
    /// cancelled directly through [`JobClient::cancel`]); those rows remain a
    /// manual recovery case.
    pub async fn reconcile_pending_deliveries(
        &self,
        limit: usize,
    ) -> WebhookResult<DeliveryReconciliationReport> {
        let limit = limit.clamp(1, MAX_DELIVERY_RECONCILIATION_LIMIT);
        let candidates = self.store.list_deliveries_without_job_id(limit).await?;
        let mut report = DeliveryReconciliationReport {
            examined: u64::try_from(candidates.len()).unwrap_or(u64::MAX),
            limit_reached: candidates.len() >= limit,
            ..DeliveryReconciliationReport::default()
        };
        for candidate in candidates {
            let current = match self.store.get_delivery(&candidate.id).await {
                Ok(Some(current)) => current,
                Ok(None) => {
                    report.skipped += 1;
                    continue;
                }
                Err(_) => {
                    report.failed += 1;
                    continue;
                }
            };
            // The scan is not a lock. A worker or another sweep may have
            // completed the delivery, or recorded a job id, since the scan.
            if current.is_terminal() || current.job_id.is_some() {
                report.skipped += 1;
                continue;
            }
            let options = self.delivery_job_options(&current.id);
            let job_id = match self
                .jobs
                .enqueue_with_options(
                    WebhookDeliveryJob {
                        delivery_id: current.id.clone(),
                    },
                    options,
                )
                .await
            {
                Ok(job_id) => job_id,
                Err(_) => {
                    // Leave the row non-terminal and job-less so the next
                    // sweep can try again. Persistent enqueue failures are
                    // reported, not silently dead-lettered by recovery.
                    report.failed += 1;
                    continue;
                }
            };
            match self
                .store
                .record_delivery_job(&current.id, &job_id, self.clock.now())
                .await
            {
                Ok(Some(_)) => report.requeued += 1,
                Ok(None) => report.skipped += 1,
                Err(_) => {
                    // The unique key keeps the job referenced by this delivery
                    // from being duplicated by a later sweep on backends that
                    // enforce unique-key deduplication.
                    report.failed += 1;
                }
            }
        }
        Ok(report)
    }

    /// Apply [`DEFAULT_DELIVERY_RECONCILIATION_LIMIT`] to
    /// [`WebhookDispatcher::reconcile_pending_deliveries`].
    pub async fn reconcile_pending_deliveries_with_defaults(
        &self,
    ) -> WebhookResult<DeliveryReconciliationReport> {
        self.reconcile_pending_deliveries(DEFAULT_DELIVERY_RECONCILIATION_LIMIT)
            .await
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

    /// Job options shared by dispatch, redelivery, and reconciliation.
    ///
    /// The delivery id is the jobs unique key for every enqueue path, so a
    /// recovery sweep cannot create a second active job for a delivery whose
    /// first job was already enqueued before a crash or failed job-id update.
    fn delivery_job_options(&self, delivery_id: &DeliveryId) -> JobOptions {
        JobOptions {
            queue: self.config.queue.clone(),
            max_attempts: self.config.max_attempts,
            retry_backoff: self.config.retry_backoff,
            unique_key: Some(format!("webhook-delivery-{}", delivery_id.as_str())),
            ..JobOptions::default()
        }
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

pub(crate) fn validate_url(url: &str, allow_insecure_http: bool) -> WebhookResult<()> {
    if url.len() > MAX_URL_BYTES {
        return Err(WebhookError::Invalid("webhook endpoint URL is too long"));
    }
    if url
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(WebhookError::Invalid("webhook endpoint URL is invalid"));
    }
    let parsed =
        Url::parse(url).map_err(|_| WebhookError::Invalid("webhook endpoint URL is invalid"))?;
    match parsed.scheme() {
        "https" => {}
        "http" => {
            // Loopback receivers are common in local development, tests, and
            // sidecars. Every other HTTP destination is plaintext on a shared
            // network and requires an explicit operator opt-in.
            if !allow_insecure_http && !is_loopback_url(&parsed) {
                return Err(WebhookError::Invalid(
                    "webhook endpoint URL must use https for non-loopback destinations",
                ));
            }
        }
        _ => {
            return Err(WebhookError::Invalid(
                "webhook endpoint URL must use http or https",
            ));
        }
    }
    if parsed.host_str().is_none() || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(WebhookError::Invalid("webhook endpoint URL is invalid"));
    }
    Ok(())
}

fn is_loopback_url(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("localhost.") {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(address)) => address.is_loopback(),
        Ok(std::net::IpAddr::V6(address)) => {
            address.is_loopback()
                || address
                    .to_ipv4_mapped()
                    .is_some_and(|address| address.is_loopback())
        }
        Err(_) => false,
    }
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
