use std::sync::Arc;
use std::time::{Duration, SystemTime};

use keldstone_clock::ManualClock;
use keldstone_jobs::JobClient;
use keldstone_webhooks::{
    DeliveryFilter, DeliveryId, DeliveryRetentionPolicy, DeliveryStatus, EndpointFailureOutcome,
    EndpointFilter, EndpointId, MemoryWebhookStore, SecretKeyId, SecretRevocation, SecretRotation,
    WebhookConfig, WebhookDelivery, WebhookDispatcher, WebhookEndpoint, WebhookError,
    WebhookFuture, WebhookSecret, WebhookStore,
};

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

fn delivery(
    id: &str,
    endpoint_id: &EndpointId,
    status: DeliveryStatus,
    created_at: SystemTime,
) -> WebhookDelivery {
    WebhookDelivery {
        id: DeliveryId::from(id),
        endpoint_id: endpoint_id.clone(),
        event_id: "evt_retention".to_owned(),
        topic: "invoice.paid".to_owned(),
        payload: serde_json::json!({"secret": "payload-must-not-leak"}),
        status,
        attempts: 0,
        last_status_code: None,
        last_error: None,
        job_id: None,
        created_at,
        updated_at: created_at,
        completed_at: status.is_terminal().then_some(created_at),
    }
}

#[tokio::test]
async fn age_retention_removes_only_terminal_records_before_the_boundary() {
    let store = MemoryWebhookStore::new();
    let endpoint = EndpointId::from("wh_ep_age");
    for (id, status, created) in [
        ("old_succeeded", DeliveryStatus::Succeeded, at(999)),
        ("old_dead", DeliveryStatus::DeadLettered, at(999)),
        ("boundary", DeliveryStatus::Succeeded, at(1000)),
        ("queued", DeliveryStatus::Queued, at(1)),
        ("retrying", DeliveryStatus::Failed, at(2)),
    ] {
        store
            .insert_delivery(delivery(id, &endpoint, status, created))
            .await
            .unwrap();
    }

    let report = store
        .purge_deliveries(DeliveryRetentionPolicy::new().older_than(at(1000)))
        .await
        .unwrap();

    assert_eq!(report.removed, 2);
    assert_eq!(report.removed_by_age, 2);
    assert_eq!(report.removed_by_count, 0);
    assert_eq!(report.remaining_terminal, 1);
    assert_eq!(report.retained_in_flight, 2);
    assert!(!report.limit_reached);
    assert!(
        store
            .get_delivery(&DeliveryId::from("old_succeeded"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("old_dead"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("boundary"))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("queued"))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("retrying"))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn count_retention_is_per_endpoint_and_keeps_newest_with_id_tie_break() {
    let store = MemoryWebhookStore::new();
    let first = EndpointId::from("wh_ep_first");
    let second = EndpointId::from("wh_ep_second");
    for (id, endpoint, status, created) in [
        ("first_old", &first, DeliveryStatus::Succeeded, at(1)),
        ("first_a", &first, DeliveryStatus::DeadLettered, at(2)),
        ("first_b", &first, DeliveryStatus::Succeeded, at(2)),
        ("first_queued", &first, DeliveryStatus::Queued, at(0)),
        ("second_old", &second, DeliveryStatus::Succeeded, at(1)),
        ("second_new", &second, DeliveryStatus::DeadLettered, at(5)),
    ] {
        store
            .insert_delivery(delivery(id, endpoint, status, created))
            .await
            .unwrap();
    }

    let report = store
        .purge_deliveries(DeliveryRetentionPolicy::new().keep_newest_per_endpoint(1))
        .await
        .unwrap();

    assert_eq!(report.removed, 3);
    assert_eq!(report.removed_by_age, 0);
    assert_eq!(report.removed_by_count, 3);
    assert_eq!(report.remaining_terminal, 2);
    assert_eq!(report.retained_in_flight, 1);
    assert!(!report.limit_reached);
    for removed in ["first_old", "first_a", "second_old"] {
        assert!(
            store
                .get_delivery(&DeliveryId::from(removed))
                .await
                .unwrap()
                .is_none(),
            "{removed} should be removed"
        );
    }
    for kept in ["first_b", "second_new", "first_queued"] {
        assert!(
            store
                .get_delivery(&DeliveryId::from(kept))
                .await
                .unwrap()
                .is_some(),
            "{kept} should be retained"
        );
    }
}

#[tokio::test]
async fn retention_runs_age_then_count_and_reports_the_removal_limit() {
    let store = MemoryWebhookStore::new();
    let endpoint = EndpointId::from("wh_ep_limit");
    for (id, created) in [
        ("one", at(1)),
        ("two", at(2)),
        ("three", at(3)),
        ("four", at(4)),
    ] {
        store
            .insert_delivery(delivery(id, &endpoint, DeliveryStatus::Succeeded, created))
            .await
            .unwrap();
    }

    let policy = DeliveryRetentionPolicy::new()
        .older_than(at(3))
        .keep_newest_per_endpoint(1);
    let report = store
        .purge_deliveries(policy.clone().max_removals(2))
        .await
        .unwrap();
    assert_eq!(report.removed, 2);
    assert_eq!(report.removed_by_age, 2);
    assert_eq!(report.removed_by_count, 0);
    assert_eq!(report.remaining_terminal, 2);
    assert!(report.limit_reached);

    let report = store
        .purge_deliveries(policy.max_removals(10))
        .await
        .unwrap();
    assert_eq!(report.removed, 1);
    assert_eq!(report.removed_by_age, 0);
    assert_eq!(report.removed_by_count, 1);
    assert_eq!(report.remaining_terminal, 1);
    assert!(!report.limit_reached);
    assert!(
        store
            .get_delivery(&DeliveryId::from("four"))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn retention_endpoint_scope_leaves_other_endpoints_alone() {
    let store = MemoryWebhookStore::new();
    let first = EndpointId::from("wh_ep_first");
    let second = EndpointId::from("wh_ep_second");
    store
        .insert_delivery(delivery(
            "first_terminal",
            &first,
            DeliveryStatus::Succeeded,
            at(1),
        ))
        .await
        .unwrap();
    store
        .insert_delivery(delivery(
            "second_terminal",
            &second,
            DeliveryStatus::Succeeded,
            at(1),
        ))
        .await
        .unwrap();
    store
        .insert_delivery(delivery(
            "second_queued",
            &second,
            DeliveryStatus::Queued,
            at(1),
        ))
        .await
        .unwrap();

    let report = store
        .purge_deliveries(
            DeliveryRetentionPolicy::new()
                .endpoint(second.clone())
                .keep_newest_per_endpoint(0),
        )
        .await
        .unwrap();
    assert_eq!(report.removed, 1);
    assert_eq!(report.remaining_terminal, 0);
    assert_eq!(report.retained_in_flight, 1);
    assert!(
        store
            .get_delivery(&DeliveryId::from("first_terminal"))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("second_terminal"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("second_queued"))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn endpoint_deletion_keeps_history_until_explicit_retention() {
    let store = MemoryWebhookStore::new();
    let endpoint = EndpointId::from("wh_ep_deleted");
    store
        .insert_delivery(delivery(
            "terminal",
            &endpoint,
            DeliveryStatus::DeadLettered,
            at(1),
        ))
        .await
        .unwrap();
    store
        .insert_delivery(delivery(
            "in_flight",
            &endpoint,
            DeliveryStatus::Queued,
            at(1),
        ))
        .await
        .unwrap();
    store.delete_endpoint(&endpoint).await.unwrap();

    assert!(
        store
            .get_delivery(&DeliveryId::from("terminal"))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("in_flight"))
            .await
            .unwrap()
            .is_some()
    );

    let report = store
        .purge_deliveries(
            DeliveryRetentionPolicy::new()
                .endpoint(endpoint)
                .keep_newest_per_endpoint(0),
        )
        .await
        .unwrap();
    assert_eq!(report.removed, 1);
    assert_eq!(report.removed_by_count, 1);
    assert_eq!(report.retained_in_flight, 1);
    assert!(
        store
            .get_delivery(&DeliveryId::from("terminal"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("in_flight"))
            .await
            .unwrap()
            .is_some()
    );
}

struct LegacyStore;

fn legacy() -> WebhookError {
    WebhookError::Invalid("legacy store operation is unsupported")
}

impl WebhookStore for LegacyStore {
    fn insert_endpoint(&self, _: WebhookEndpoint) -> WebhookFuture<'_, ()> {
        Box::pin(async { Err(legacy()) })
    }

    fn get_endpoint<'a>(&'a self, _: &'a EndpointId) -> WebhookFuture<'a, Option<WebhookEndpoint>> {
        Box::pin(async { Err(legacy()) })
    }

    fn list_endpoints(&self, _: EndpointFilter) -> WebhookFuture<'_, Vec<WebhookEndpoint>> {
        Box::pin(async { Err(legacy()) })
    }

    fn update_endpoint(&self, _: WebhookEndpoint) -> WebhookFuture<'_, ()> {
        Box::pin(async { Err(legacy()) })
    }

    fn delete_endpoint<'a>(&'a self, _: &'a EndpointId) -> WebhookFuture<'a, ()> {
        Box::pin(async { Err(legacy()) })
    }

    fn record_endpoint_failure<'a>(
        &'a self,
        _: &'a EndpointId,
        _: u32,
        _: &'a str,
        _: SystemTime,
    ) -> WebhookFuture<'a, EndpointFailureOutcome> {
        Box::pin(async { Err(legacy()) })
    }

    fn record_endpoint_success<'a>(
        &'a self,
        _: &'a EndpointId,
        _: SystemTime,
    ) -> WebhookFuture<'a, ()> {
        Box::pin(async { Err(legacy()) })
    }

    fn insert_secret(&self, _: WebhookSecret) -> WebhookFuture<'_, ()> {
        Box::pin(async { Err(legacy()) })
    }

    fn get_secret<'a>(&'a self, _: &'a SecretKeyId) -> WebhookFuture<'a, Option<WebhookSecret>> {
        Box::pin(async { Err(legacy()) })
    }

    fn update_secret(&self, _: WebhookSecret) -> WebhookFuture<'_, ()> {
        Box::pin(async { Err(legacy()) })
    }

    fn delete_secret<'a>(&'a self, _: &'a SecretKeyId) -> WebhookFuture<'a, ()> {
        Box::pin(async { Err(legacy()) })
    }

    fn rotate_endpoint_secret(&self, _: SecretRotation) -> WebhookFuture<'_, WebhookEndpoint> {
        Box::pin(async { Err(legacy()) })
    }

    fn revoke_endpoint_secret(&self, _: SecretRevocation) -> WebhookFuture<'_, WebhookEndpoint> {
        Box::pin(async { Err(legacy()) })
    }

    fn insert_delivery(&self, _: WebhookDelivery) -> WebhookFuture<'_, ()> {
        Box::pin(async { Err(legacy()) })
    }

    fn get_delivery<'a>(&'a self, _: &'a DeliveryId) -> WebhookFuture<'a, Option<WebhookDelivery>> {
        Box::pin(async { Err(legacy()) })
    }

    fn list_deliveries(&self, _: DeliveryFilter) -> WebhookFuture<'_, Vec<WebhookDelivery>> {
        Box::pin(async { Err(legacy()) })
    }

    fn update_delivery(&self, _: WebhookDelivery) -> WebhookFuture<'_, ()> {
        Box::pin(async { Err(legacy()) })
    }
}

#[tokio::test]
async fn custom_stores_keep_the_safe_retention_default() {
    let error = LegacyStore
        .purge_deliveries(DeliveryRetentionPolicy::recommended(at(1_000_000)))
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::Invalid(_)));
    assert!(
        error
            .to_string()
            .contains("does not support delivery retention")
    );
}

#[tokio::test]
async fn dispatcher_default_retention_uses_the_dispatcher_clock() {
    let store = MemoryWebhookStore::new();
    let endpoint = EndpointId::from("wh_ep_clock");
    for (id, status, created) in [
        ("old", DeliveryStatus::Succeeded, at(0)),
        ("recent", DeliveryStatus::Succeeded, at(31 * 24 * 60 * 60)),
        ("queued", DeliveryStatus::Queued, at(0)),
    ] {
        store
            .insert_delivery(delivery(id, &endpoint, status, created))
            .await
            .unwrap();
    }
    let clock = Arc::new(ManualClock::unix_epoch());
    let dispatcher =
        WebhookDispatcher::new(store.clone(), JobClient::memory(), WebhookConfig::default())
            .unwrap()
            .with_clock(clock.clone());
    clock.advance(Duration::from_secs(31 * 24 * 60 * 60));

    let report = dispatcher.purge_deliveries_with_defaults().await.unwrap();
    assert_eq!(report.removed, 1);
    assert_eq!(report.removed_by_age, 1);
    assert_eq!(report.remaining_terminal, 1);
    assert_eq!(report.retained_in_flight, 1);
    assert!(
        store
            .get_delivery(&DeliveryId::from("old"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("recent"))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("queued"))
            .await
            .unwrap()
            .is_some()
    );
}
