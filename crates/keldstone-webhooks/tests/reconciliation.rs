use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone_jobs::{JobClient, JobFilter};
use keldstone_webhooks::{
    DEFAULT_QUEUE, DeliveryFilter, DeliveryId, DeliveryStatus, EndpointFailureOutcome,
    EndpointFilter, EndpointId, MemoryWebhookStore, NewWebhookEndpoint, SecretKeyId,
    SecretRevocation, SecretRotation, WebhookConfig, WebhookDelivery, WebhookDispatcher,
    WebhookEndpoint, WebhookError, WebhookEvent, WebhookFuture, WebhookSecret, WebhookStore,
};
use serde_json::json;
use tokio::sync::Notify;

fn config() -> WebhookConfig {
    WebhookConfig::default()
}

fn job_filter() -> JobFilter {
    JobFilter {
        queue: Some(DEFAULT_QUEUE.to_owned()),
        status: None,
        limit: None,
    }
}

fn pending_delivery(
    endpoint_id: EndpointId,
    status: DeliveryStatus,
    created_at: SystemTime,
) -> WebhookDelivery {
    WebhookDelivery {
        id: DeliveryId::generate(),
        endpoint_id,
        event_id: "evt_reconcile".to_owned(),
        topic: "invoice.paid".to_owned(),
        payload: json!({"invoice": "in_1"}),
        status,
        attempts: 0,
        last_status_code: None,
        last_error: None,
        job_id: None,
        created_at,
        updated_at: created_at,
        completed_at: None,
    }
}

struct Gate {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

/// A memory store that can pause after committing a delivery insert and can
/// fail the next delivery update. Both simulate the two failure windows a real
/// async store has between inserting the delivery, enqueueing its job, and
/// recording the job id.
#[derive(Clone)]
struct ControlledStore {
    inner: MemoryWebhookStore,
    gate: Option<Arc<Gate>>,
    fail_next_delivery_update: Arc<AtomicBool>,
}

impl ControlledStore {
    fn new() -> Self {
        Self {
            inner: MemoryWebhookStore::new(),
            gate: None,
            fail_next_delivery_update: Arc::new(AtomicBool::new(false)),
        }
    }

    fn gated_after_insert() -> (Self, Arc<Notify>) {
        let entered = Arc::new(Notify::new());
        let store = Self {
            inner: MemoryWebhookStore::new(),
            gate: Some(Arc::new(Gate {
                entered: Arc::clone(&entered),
                release: Arc::new(Notify::new()),
            })),
            fail_next_delivery_update: Arc::new(AtomicBool::new(false)),
        };
        (store, entered)
    }

    fn failing_next_delivery_update() -> Self {
        let store = Self::new();
        store
            .fail_next_delivery_update
            .store(true, Ordering::SeqCst);
        store
    }
}

impl WebhookStore for ControlledStore {
    fn insert_endpoint(&self, endpoint: WebhookEndpoint) -> WebhookFuture<'_, ()> {
        Box::pin(async move { self.inner.insert_endpoint(endpoint).await })
    }

    fn get_endpoint<'a>(
        &'a self,
        id: &'a EndpointId,
    ) -> WebhookFuture<'a, Option<WebhookEndpoint>> {
        Box::pin(async move { self.inner.get_endpoint(id).await })
    }

    fn list_endpoints(&self, filter: EndpointFilter) -> WebhookFuture<'_, Vec<WebhookEndpoint>> {
        Box::pin(async move { self.inner.list_endpoints(filter).await })
    }

    fn update_endpoint(&self, endpoint: WebhookEndpoint) -> WebhookFuture<'_, ()> {
        Box::pin(async move { self.inner.update_endpoint(endpoint).await })
    }

    fn delete_endpoint<'a>(&'a self, id: &'a EndpointId) -> WebhookFuture<'a, ()> {
        Box::pin(async move { self.inner.delete_endpoint(id).await })
    }

    fn record_endpoint_failure<'a>(
        &'a self,
        id: &'a EndpointId,
        max_consecutive_failures: u32,
        disabled_reason: &'a str,
        now: SystemTime,
    ) -> WebhookFuture<'a, EndpointFailureOutcome> {
        Box::pin(async move {
            self.inner
                .record_endpoint_failure(id, max_consecutive_failures, disabled_reason, now)
                .await
        })
    }

    fn record_endpoint_success<'a>(
        &'a self,
        id: &'a EndpointId,
        now: SystemTime,
    ) -> WebhookFuture<'a, ()> {
        Box::pin(async move { self.inner.record_endpoint_success(id, now).await })
    }

    fn insert_secret(&self, secret: WebhookSecret) -> WebhookFuture<'_, ()> {
        Box::pin(async move { self.inner.insert_secret(secret).await })
    }

    fn get_secret<'a>(
        &'a self,
        key_id: &'a SecretKeyId,
    ) -> WebhookFuture<'a, Option<WebhookSecret>> {
        Box::pin(async move { self.inner.get_secret(key_id).await })
    }

    fn update_secret(&self, secret: WebhookSecret) -> WebhookFuture<'_, ()> {
        Box::pin(async move { self.inner.update_secret(secret).await })
    }

    fn delete_secret<'a>(&'a self, key_id: &'a SecretKeyId) -> WebhookFuture<'a, ()> {
        Box::pin(async move { self.inner.delete_secret(key_id).await })
    }

    fn rotate_endpoint_secret(
        &self,
        rotation: SecretRotation,
    ) -> WebhookFuture<'_, WebhookEndpoint> {
        Box::pin(async move { self.inner.rotate_endpoint_secret(rotation).await })
    }

    fn revoke_endpoint_secret(
        &self,
        revocation: SecretRevocation,
    ) -> WebhookFuture<'_, WebhookEndpoint> {
        Box::pin(async move { self.inner.revoke_endpoint_secret(revocation).await })
    }

    fn insert_delivery(&self, delivery: WebhookDelivery) -> WebhookFuture<'_, ()> {
        Box::pin(async move {
            self.inner.insert_delivery(delivery).await?;
            if let Some(gate) = &self.gate {
                gate.entered.notify_one();
                gate.release.notified().await;
            }
            Ok(())
        })
    }

    fn get_delivery<'a>(
        &'a self,
        id: &'a DeliveryId,
    ) -> WebhookFuture<'a, Option<WebhookDelivery>> {
        Box::pin(async move { self.inner.get_delivery(id).await })
    }

    fn list_deliveries(&self, filter: DeliveryFilter) -> WebhookFuture<'_, Vec<WebhookDelivery>> {
        Box::pin(async move { self.inner.list_deliveries(filter).await })
    }

    fn update_delivery(&self, delivery: WebhookDelivery) -> WebhookFuture<'_, ()> {
        Box::pin(async move {
            if self.fail_next_delivery_update.swap(false, Ordering::SeqCst) {
                return Err(WebhookError::store(
                    "injected delivery job-id update failure",
                ));
            }
            self.inner.update_delivery(delivery).await
        })
    }
}

#[tokio::test]
async fn cancelled_dispatch_is_recovered_by_reconciliation() {
    let jobs = JobClient::memory();
    let (store, entered) = ControlledStore::gated_after_insert();
    let dispatcher = WebhookDispatcher::new(store, jobs.clone(), config()).unwrap();
    dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();

    let task = tokio::spawn({
        let dispatcher = dispatcher.clone();
        async move {
            dispatcher
                .dispatch(WebhookEvent::new(
                    "owner_1",
                    "invoice.paid",
                    json!({"invoice": "in_1"}),
                ))
                .await
        }
    });
    // The store has committed the delivery but has not returned, so dispatch
    // has not reached the jobs enqueue yet.
    entered.notified().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());

    let deliveries = dispatcher
        .deliveries(DeliveryFilter::default())
        .await
        .unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].status, DeliveryStatus::Queued);
    assert!(deliveries[0].job_id.is_none());
    assert!(jobs.list(job_filter()).await.unwrap().is_empty());

    let report = dispatcher.reconcile_pending_deliveries(10).await.unwrap();
    assert_eq!(report.examined, 1);
    assert_eq!(report.requeued, 1);
    assert_eq!(report.failed, 0);
    assert_eq!(report.skipped, 0);
    assert!(!report.limit_reached);

    let recovered = dispatcher
        .delivery(&deliveries[0].id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.status, DeliveryStatus::Queued);
    assert!(recovered.job_id.is_some());
    let queued_jobs = jobs.list(job_filter()).await.unwrap();
    assert_eq!(queued_jobs.len(), 1);
    assert_eq!(Some(&queued_jobs[0].id), recovered.job_id.as_ref());
}

#[tokio::test]
async fn a_lost_job_id_update_is_recovered_without_a_duplicate_job() {
    let jobs = JobClient::memory();
    let store = ControlledStore::failing_next_delivery_update();
    let dispatcher = WebhookDispatcher::new(store, jobs.clone(), config()).unwrap();
    dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();

    // The store accepts the enqueue but fails the first update that would
    // record the job id, so dispatch returns a store error after the job
    // already exists.
    let error = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_1"}),
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::Store(_)));
    let deliveries = dispatcher
        .deliveries(DeliveryFilter::default())
        .await
        .unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].status, DeliveryStatus::Queued);
    assert!(deliveries[0].job_id.is_none());
    let jobs_before = jobs.list(job_filter()).await.unwrap();
    assert_eq!(jobs_before.len(), 1);

    let report = dispatcher.reconcile_pending_deliveries(10).await.unwrap();
    assert_eq!(report.examined, 1);
    assert_eq!(report.requeued, 1);
    assert_eq!(report.failed, 0);

    let recovered = dispatcher
        .delivery(&deliveries[0].id)
        .await
        .unwrap()
        .unwrap();
    let jobs_after = jobs.list(job_filter()).await.unwrap();
    // The delivery id is the jobs unique key, so reconciliation reused the
    // already-enqueued job instead of creating a second one.
    assert_eq!(jobs_after.len(), 1);
    assert_eq!(recovered.job_id.as_ref(), Some(&jobs_after[0].id));
}

#[tokio::test]
async fn reconciliation_is_bounded_idempotent_and_ignores_terminal_rows() {
    let jobs = JobClient::memory();
    let store = MemoryWebhookStore::new();
    let dispatcher = WebhookDispatcher::new(store.clone(), jobs.clone(), config()).unwrap();
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let endpoint_id = created.endpoint.id;
    let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mut pending = Vec::new();
    for (offset, status) in [
        (0, DeliveryStatus::Queued),
        (1, DeliveryStatus::Failed),
        (2, DeliveryStatus::Queued),
    ] {
        let delivery = pending_delivery(
            endpoint_id.clone(),
            status,
            base + Duration::from_secs(offset),
        );
        store.insert_delivery(delivery.clone()).await.unwrap();
        pending.push(delivery);
    }
    let terminal = pending_delivery(
        endpoint_id,
        DeliveryStatus::DeadLettered,
        base + Duration::from_secs(3),
    );
    store.insert_delivery(terminal.clone()).await.unwrap();

    let first = dispatcher.reconcile_pending_deliveries(2).await.unwrap();
    assert_eq!(first.examined, 2);
    assert_eq!(first.requeued, 2);
    assert_eq!(first.failed, 0);
    assert_eq!(first.skipped, 0);
    assert!(first.limit_reached);
    assert_eq!(jobs.list(job_filter()).await.unwrap().len(), 2);
    // Intermediate terminal rows are never eligible.
    assert!(
        store
            .get_delivery(&terminal.id)
            .await
            .unwrap()
            .unwrap()
            .job_id
            .is_none()
    );

    let second = dispatcher.reconcile_pending_deliveries(2).await.unwrap();
    assert_eq!(second.examined, 1);
    assert_eq!(second.requeued, 1);
    assert!(!second.limit_reached);
    assert_eq!(jobs.list(job_filter()).await.unwrap().len(), 3);

    // Repeating the sweep after everything is linked does no work.
    let third = dispatcher.reconcile_pending_deliveries(2).await.unwrap();
    assert_eq!(third.examined, 0);
    assert_eq!(third.requeued, 0);
    assert!(!third.limit_reached);
    assert_eq!(jobs.list(job_filter()).await.unwrap().len(), 3);
    assert!(
        store
            .get_delivery(&terminal.id)
            .await
            .unwrap()
            .unwrap()
            .job_id
            .is_none()
    );

    // Simulate a crash after the enqueue but before the job id was persisted.
    let mut lost = store.get_delivery(&pending[0].id).await.unwrap().unwrap();
    let existing_job = lost.job_id.clone().expect("job id recorded by sweep");
    lost.job_id = None;
    store.update_delivery(lost).await.unwrap();
    let fourth = dispatcher.reconcile_pending_deliveries(10).await.unwrap();
    assert_eq!(fourth.examined, 1);
    assert_eq!(fourth.requeued, 1);
    let restored = store.get_delivery(&pending[0].id).await.unwrap().unwrap();
    assert_eq!(restored.job_id, Some(existing_job));
    // The active job was reused through the unique key.
    assert_eq!(jobs.list(job_filter()).await.unwrap().len(), 3);
}

#[tokio::test]
async fn default_reconciliation_limit_is_used_by_the_defaults_helper() {
    let jobs = JobClient::memory();
    let store = MemoryWebhookStore::new();
    let dispatcher = WebhookDispatcher::new(store.clone(), jobs.clone(), config()).unwrap();
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let delivery = pending_delivery(
        created.endpoint.id,
        DeliveryStatus::Queued,
        UNIX_EPOCH + Duration::from_secs(1),
    );
    store.insert_delivery(delivery.clone()).await.unwrap();

    let report = dispatcher
        .reconcile_pending_deliveries_with_defaults()
        .await
        .unwrap();
    assert_eq!(report.examined, 1);
    assert_eq!(report.requeued, 1);
    assert!(
        store
            .get_delivery(&delivery.id)
            .await
            .unwrap()
            .unwrap()
            .job_id
            .is_some()
    );
}

#[tokio::test]
async fn a_failed_enqueue_with_a_lost_dead_letter_update_is_recovered_later() {
    let failing_jobs = JobClient::memory().with_max_payload_bytes(1);
    let working_jobs = JobClient::memory();
    let store = ControlledStore::failing_next_delivery_update();
    let failing_dispatcher = WebhookDispatcher::new(store.clone(), failing_jobs, config()).unwrap();
    failing_dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();

    // Both the enqueue and the best-effort dead-letter update fail. The row
    // must remain queued without a job id, not disappear or appear terminal.
    let error = failing_dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_1"}),
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::Jobs(_)));
    let deliveries = failing_dispatcher
        .deliveries(DeliveryFilter::default())
        .await
        .unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].status, DeliveryStatus::Queued);
    assert!(deliveries[0].job_id.is_none());
    assert!(working_jobs.list(job_filter()).await.unwrap().is_empty());

    // A dispatcher with a healthy jobs client recovers the row.
    let recovering_dispatcher =
        WebhookDispatcher::new(store, working_jobs.clone(), config()).unwrap();
    let report = recovering_dispatcher
        .reconcile_pending_deliveries(10)
        .await
        .unwrap();
    assert_eq!(report.examined, 1);
    assert_eq!(report.requeued, 1);
    assert_eq!(working_jobs.list(job_filter()).await.unwrap().len(), 1);
    let recovered = recovering_dispatcher
        .delivery(&deliveries[0].id)
        .await
        .unwrap()
        .unwrap();
    assert!(recovered.job_id.is_some());
}
