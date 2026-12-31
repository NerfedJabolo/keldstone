//! Reliable outbound customer webhooks for Keldstone.
//!
//! This companion crate adds outbound customer webhook subscriptions on top of
//! existing Keldstone building blocks:
//!
//! - [`keldstone_jobs`] is the durable queue: every delivery attempt is a job
//!   that retries with the jobs backend's backoff and dead-letters on
//!   exhaustion.
//! - [`keldstone_http_client`] performs the bounded outbound HTTP request. The
//!   default URL policy is [`keldstone_http_client::UrlPolicy::public_only`];
//!   permit a specific host (for example a loopback receiver in tests) with
//!   [`WebhookConfig::url_policy`] or [`WebhookConfig::allow_host`]. Endpoint
//!   URLs must use HTTPS unless the destination is loopback; plaintext HTTP to
//!   a public or other non-loopback host requires the explicit
//!   [`WebhookDispatcher::allow_insecure_http`] opt-in. Deliveries never follow
//!   redirects, and the scheme rule is re-checked when a delivery is sent so
//!   custom stores or legacy rows cannot bypass it.
//! - [`keldstone_webhook`] provides the timestamped HMAC-SHA256 signature used
//!   by the `x-keldstone-signature` header.
//!
//! Endpoints subscribe an owner to one or more topics (or `"*"` for all).
//! Dispatching an event stores a small delivery record and enqueues a job
//! containing only the delivery id, so event payloads stay out of the jobs
//! table. The delivery record keeps the bounded payload and the latest safe
//! status/error for inspection.
//!
//! Persistence is behind the async [`WebhookStore`] trait. The default build
//! uses the bounded [`MemoryWebhookStore`]; the optional `sqlx` feature, with
//! one of the `sqlite`, `postgres`, or `mysql` driver features, adds a
//! fixed-schema SQLx store and setup helpers. By default signing secrets are
//! stored raw for compatibility with Keldstone 1.0; in-memory and SQLx stores
//! can optionally encrypt them at rest with a caller-provided AES-256-GCM key
//! or a versioned key ring. [`WebhookSecret::secret`] remains plaintext in
//! memory and API results, and its `Debug` output stays redacted.
//!
//! Retention is explicit and terminal-only. [`DeliveryRetentionPolicy`] can
//! remove `succeeded` and `dead_lettered` deliveries by age and/or per-endpoint
//! count; `queued` and `failed` (retrying) deliveries are always protected.
//! Endpoint deletion keeps delivery history, so cleanup is an explicit
//! [`WebhookDispatcher::purge_deliveries`] call with a report. The default
//! policy recommendations are 30 days and 1,000 newest terminal deliveries per
//! endpoint, with at most 10,000 removals per call.
//!
//! Delivery insertion and job enqueue are not one transaction. Each enqueue
//! uses the delivery id as the jobs unique key, job ids are attached with a
//! compare-and-set that never changes delivery progress (so a concurrently
//! completing worker is not overwritten back to `queued`), and
//! [`WebhookDispatcher::reconcile_pending_deliveries`] is the explicit,
//! bounded recovery path for a process that stopped between committing a
//! delivery row and recording its job id: it re-enqueues non-terminal
//! deliveries that have no recorded job id, oldest first, and reports what it
//! examined, requeued, failed, or skipped. Like retention, reconciliation is
//! not automatic; run it from the application's maintenance loop or after a
//! restart. The `keldstone-stack` housekeeping bundle can schedule it with
//! `Housekeeping::webhooks_reconcile`; this crate remains scheduler-free.
//! Endpoint creation with its initial secret, and endpoint deletion with its
//! secrets, are atomic in the in-memory and SQLx stores.
//!
//! A terminal dead-lettered delivery can be redelivered with
//! [`WebhookDispatcher::redeliver_delivery`]. Redelivery creates a new delivery
//! id, leaves the original record intact, starts a fresh attempt budget using
//! the dispatcher configuration, and creates one job; it uses the endpoint's
//! current URL and signing key and still goes through the configured SSRF
//! policy. [`WebhookAdminService`] adds owner-scoped inspection, redelivery,
//! and retention behind an application-supplied
//! [`WebhookAdminAuthorizer`]. This crate does not authenticate callers or
//! mount HTTP routes; applications must authorize their admin routes and pass
//! the authoritative owner id. With the optional `audit` feature, admin
//! redelivery/retention operations can be recorded in `keldstone-audit` without
//! payloads or secrets. Signing-secret encryption is optional and configured
//! on the store; it is not a separate cargo feature.
//!
//! ```
//! use keldstone_jobs::JobClient;
//! use keldstone_webhooks::{NewWebhookEndpoint, WebhookDispatcher, WebhookEvent};
//! use serde_json::json;
//!
//! # async fn example() -> Result<(), keldstone_webhooks::WebhookError> {
//! let jobs = JobClient::memory();
//! let dispatcher = WebhookDispatcher::memory(jobs.clone())?;
//! let created = dispatcher
//!     .create_endpoint(NewWebhookEndpoint::new(
//!         "owner_1",
//!         "https://example.com/hooks",
//!         ["invoice.paid"],
//!     ))
//!     .await?;
//! // The raw secret is returned once. Persist it in the customer's secret
//! // store and verify signatures with it.
//! let raw_secret = created.secret.secret.clone();
//! let worker = dispatcher.worker(());
//! let event = WebhookEvent::new("owner_1", "invoice.paid", json!({"invoice": "in_1"}));
//! let deliveries = dispatcher.dispatch(event).await?;
//! // In an application, run `worker.run().await` as a supervised task.
//! let _ = (raw_secret, worker, deliveries);
//! # Ok(())
//! # }
//! ```
//!
//! # Encryption at rest
//!
//! Stores without a cipher keep the Keldstone 1.0 raw `secret_material`
//! behavior. To opt in, configure the store with a [`SecretCipher`] or a
//! [`WebhookSecretKeyRing`]:
//!
//! ```no_run
//! use keldstone_jobs::JobClient;
//! use keldstone_webhooks::{
//!     EncryptionKeyId, MemoryWebhookStore, WebhookConfig, WebhookDispatcher,
//!     WebhookError, WebhookSecretKeyRing,
//! };
//!
//! async fn encrypted_dispatcher() -> Result<WebhookDispatcher, WebhookError> {
//!     let v1 = EncryptionKeyId::new("v1")
//!         .map_err(|_| WebhookError::Invalid("invalid webhook encryption key id"))?;
//!     let key_ring = WebhookSecretKeyRing::new(v1, load_key_from_secret_manager());
//!     // Or use `SecretCipher::new(key)` for a single key.
//!     let store = MemoryWebhookStore::new().with_secret_key_ring(key_ring);
//!     // Retain a clone if the application needs to rotate the key ring at
//!     // runtime; clones share the same key-ring configuration.
//!     WebhookDispatcher::new(store, JobClient::memory(), WebhookConfig::default())
//! }
//! # fn load_key_from_secret_manager() -> [u8; 32] { [7; 32] }
//! ```
//!
//! Encryption uses AES-256-GCM with a fresh 96-bit nonce per write and stores
//! an authenticated text envelope in the existing `secret_material` text
//! column:
//! `keldstone-whsec:v1:<encryption-key-id>:<base64url-nonce>:<base64url-ciphertext>`.
//! The additional authenticated data binds the envelope to the encryption key
//! id and the signing-secret key id, so ciphertext moved to another signing-key
//! row fails decryption. No DDL change or migration column is required.
//!
//! New secrets and rotations are always encrypted when a key ring is
//! configured. Legacy plaintext rows are rejected by default; enable explicit
//! legacy plaintext reading with [`WebhookSecretKeyRing::with_legacy_plaintext`]
//! or the store's `set_secret_legacy_plaintext` method during migration, then
//! call [`WebhookStore::rewrap_secrets`] (a rewrap pass) and disable legacy
//! mode.
//! For key rotation, add the new key, activate it, rewrap all rows, and only
//! then retire the old key; unknown, retired, wrong, and tampered keys fail
//! safely without falling back to plaintext. Keys are never generated,
//! persisted, or logged by the store. Keep them in a secret manager and retain
//! a rollback copy until every row has been rewrapped. Encryption protects the
//! database/backups at rest; it does not protect process memory, query logs,
//! delivery payloads, or endpoint URLs, and this crate does not zeroize key
//! material. See the crate README for the full rotation and migration steps.
//!
//! # Signing contract
//!
//! Each delivery is a `POST` with a JSON body of the form
//! `{"id": "<event id>", "topic": "<topic>", "created_at": <unix seconds>,
//! "data": <payload>}`. The `x-keldstone-timestamp` header is Unix seconds and
//! the signature is HMAC-SHA256 over `"{timestamp}.{body}"`, using the
//! endpoint's current secret. The `x-keldstone-signature` header is formatted as
//! `sha256=<lowercase hex>` and [`keldstone_webhook::verify_timestamped_signature`]
//! accepts it. `x-keldstone-key-id` identifies the signing key.
//!
//! While a rotated secret is inside its grace period, the same timestamp and
//! body are also signed with the previous secret and sent as
//! `x-keldstone-signature-previous` / `x-keldstone-key-id-previous`. Receivers can
//! migrate at their own pace and must reject a signature if the timestamp is
//! outside their tolerance window.

mod admin;
mod config;
mod crypto;
mod delivery;
mod dispatcher;
mod error;
mod model;
mod reconcile;
mod retention;
mod signing;
#[cfg(feature = "sqlx")]
mod sqlx_store;
mod store;

pub use admin::{WebhookAdminAction, WebhookAdminAuthorizer, WebhookAdminService};
pub use config::{DEFAULT_QUEUE, WebhookConfig};
pub use crypto::{
    DEFAULT_ENCRYPTION_KEY_ID, EncryptedWebhookSecret, EncryptionKeyId, EncryptionKeyMetadata,
    EncryptionKeyRingMetadata, EncryptionKeyState, MAX_ENCRYPTION_KEY_ID_LEN, SecretCipher,
    SecretEncryptionError, SecretEncryptionResult, SecretRewrapFailure, SecretRewrapOutcome,
    SecretRewrapReport, WebhookSecretKeyRing,
};
pub use delivery::{WEBHOOK_DELIVERY_JOB_NAME, WebhookDeliveryJob};
pub use dispatcher::WebhookDispatcher;
pub use error::{MAX_MESSAGE_BYTES, WebhookError, WebhookResult};
pub use model::{
    CreatedWebhookEndpoint, DeliveryId, DeliveryStatus, EndpointId, NewWebhookEndpoint,
    SecretKeyId, WebhookDelivery, WebhookEndpoint, WebhookEndpointUpdate, WebhookEvent,
    WebhookSecret,
};
pub use reconcile::{
    DEFAULT_DELIVERY_RECONCILIATION_LIMIT, DeliveryReconciliationReport,
    MAX_DELIVERY_RECONCILIATION_LIMIT,
};
pub use retention::{
    DEFAULT_DELIVERY_RETENTION_AGE, DEFAULT_DELIVERY_RETENTION_LIMIT,
    DEFAULT_DELIVERY_RETENTION_PER_ENDPOINT, DeliveryRetentionPolicy, DeliveryRetentionReport,
    MAX_DELIVERY_RETENTION_LIMIT,
};
pub use signing::{
    KEY_ID_HEADER, PREVIOUS_KEY_ID_HEADER, PREVIOUS_SIGNATURE_HEADER, SIGNATURE_HEADER,
    TIMESTAMP_HEADER,
};
#[cfg(feature = "sqlx")]
pub use sqlx_store::{
    SqlxWebhookStore, WEBHOOK_RETENTION_INDEX_MYSQL_SQL, WEBHOOK_RETENTION_INDEX_SQL,
    WEBHOOK_SCHEMA_MYSQL_SQL, WEBHOOK_SCHEMA_SQL, setup, setup_retention_indexes,
};
#[cfg(all(feature = "sqlx", feature = "mysql"))]
pub use sqlx_store::{setup_mysql, setup_retention_indexes_mysql};
#[cfg(all(feature = "sqlx", feature = "postgres"))]
pub use sqlx_store::{setup_postgres, setup_retention_indexes_postgres};
#[cfg(all(feature = "sqlx", feature = "sqlite"))]
pub use sqlx_store::{setup_retention_indexes_sqlite, setup_sqlite};
pub use store::{
    DeliveryFilter, EndpointFailureOutcome, EndpointFilter, MemoryWebhookStore, SecretRevocation,
    SecretRotation, WebhookFuture, WebhookStore,
};

/// Reason stored on endpoints that were automatically disabled after the
/// configured number of consecutive delivery failures.
pub const AUTO_DISABLED_REASON: &str = "consecutive delivery failures reached the configured limit";
