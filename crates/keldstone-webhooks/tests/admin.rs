mod common;

use std::time::Duration;

use common::{MockResponse, MockUpstream};
use http::StatusCode;
use keldstone_http_client::UrlPolicy;
use keldstone_jobs::JobClient;
use keldstone_webhooks::{
    DeliveryFilter, DeliveryRetentionPolicy, DeliveryStatus, EndpointFilter, NewWebhookEndpoint,
    WebhookAdminAction, WebhookAdminService, WebhookConfig, WebhookDispatcher, WebhookError,
    WebhookEvent, WebhookResult,
};
use serde_json::json;

#[cfg(feature = "audit")]
use keldstone_audit::{AuditOutcome, MemoryAuditSink};

fn test_config() -> WebhookConfig {
    WebhookConfig::default()
        .url_policy(UrlPolicy::public_only().allow_host("127.0.0.1"))
        .retry_backoff(Duration::from_millis(1))
}

fn admin_allowed(
    actor: &str,
    _action: WebhookAdminAction,
    _owner_id: Option<&str>,
) -> WebhookResult<()> {
    if actor == "admin" {
        Ok(())
    } else {
        Err(WebhookError::Invalid(
            "webhook admin action is not authorized",
        ))
    }
}

fn tenant_only(
    actor: &str,
    _action: WebhookAdminAction,
    owner_id: Option<&str>,
) -> WebhookResult<()> {
    if actor == "admin" && owner_id.is_some() {
        Ok(())
    } else {
        Err(WebhookError::Invalid(
            "webhook admin action is not authorized",
        ))
    }
}

#[tokio::test]
async fn admin_service_scopes_listing_and_redelivery_to_the_owner() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::INTERNAL_SERVER_ERROR));
    let dispatcher =
        WebhookDispatcher::memory_with_config(JobClient::memory(), test_config().max_attempts(1))
            .unwrap();
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            format!("{}/hook", upstream.base_url()),
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let deliveries = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_1"}),
        ))
        .await
        .unwrap();
    let delivery_id = deliveries[0].clone();
    let service = WebhookAdminService::new(dispatcher.clone(), admin_allowed);

    assert_eq!(
        service
            .endpoints("admin", "owner_1", EndpointFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        service
            .endpoints("admin", "owner_2", EndpointFilter::default())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        service
            .endpoint("admin", "owner_2", &created.endpoint.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        service
            .endpoints("admin", "owner_1", EndpointFilter::owner("owner_2"),)
            .await
            .unwrap_err(),
        WebhookError::Invalid(_)
    ));
    assert!(matches!(
        service
            .endpoints("intruder", "owner_1", EndpointFilter::default())
            .await
            .unwrap_err(),
        WebhookError::Invalid(_)
    ));

    assert_eq!(
        service
            .deliveries("admin", "owner_1", DeliveryFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        service
            .deliveries("admin", "owner_2", DeliveryFilter::default())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        service
            .deliveries(
                "admin",
                "owner_2",
                DeliveryFilter::default().endpoint(created.endpoint.id.clone()),
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        service
            .delivery("admin", "owner_2", &delivery_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        service
            .delivery("admin", "owner_1", &delivery_id)
            .await
            .unwrap()
            .is_some()
    );

    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.unwrap());
    let original = dispatcher.delivery(&delivery_id).await.unwrap().unwrap();
    assert_eq!(original.status, DeliveryStatus::DeadLettered);

    assert_eq!(
        service
            .redeliver_delivery("admin", "owner_2", &delivery_id)
            .await
            .unwrap_err(),
        WebhookError::NotFound
    );
    assert_eq!(
        dispatcher
            .deliveries(DeliveryFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );
    let redelivery = service
        .redeliver_delivery("admin", "owner_1", &delivery_id)
        .await
        .unwrap();
    assert_ne!(redelivery.id, delivery_id);
    assert_eq!(redelivery.status, DeliveryStatus::Queued);
    assert_eq!(
        dispatcher
            .delivery(&delivery_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        DeliveryStatus::DeadLettered
    );
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn admin_service_requires_deployment_permission_for_global_retention() {
    let dispatcher = WebhookDispatcher::memory(JobClient::memory()).unwrap();
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let service = WebhookAdminService::new(dispatcher.clone(), tenant_only);

    assert!(matches!(
        service
            .purge_deliveries("admin", DeliveryRetentionPolicy::new())
            .await
            .unwrap_err(),
        WebhookError::Invalid(_)
    ));
    assert!(matches!(
        service
            .purge_deliveries_with_defaults("admin")
            .await
            .unwrap_err(),
        WebhookError::Invalid(_)
    ));
    let report = service
        .purge_endpoint_deliveries(
            "admin",
            "owner_1",
            &created.endpoint.id,
            DeliveryRetentionPolicy::new().keep_newest_per_endpoint(0),
        )
        .await
        .unwrap();
    assert_eq!(report.removed, 0);
    assert_eq!(report.retained_in_flight, 0);
    assert_eq!(
        service
            .purge_endpoint_deliveries(
                "admin",
                "owner_2",
                &created.endpoint.id,
                DeliveryRetentionPolicy::new(),
            )
            .await
            .unwrap_err(),
        WebhookError::NotFound
    );
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn admin_service_records_safe_audit_events_for_denial_redelivery_and_retention() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::INTERNAL_SERVER_ERROR));
    let dispatcher =
        WebhookDispatcher::memory_with_config(JobClient::memory(), test_config().max_attempts(1))
            .unwrap();
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            format!("{}/hook", upstream.base_url()),
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let deliveries = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"secret": "audit_payload_secret"}),
        ))
        .await
        .unwrap();
    let delivery_id = deliveries[0].clone();
    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.unwrap());

    let sink = MemoryAuditSink::new(16);
    let service =
        WebhookAdminService::new(dispatcher.clone(), admin_allowed).with_audit(sink.clone());
    assert!(matches!(
        service
            .endpoints("intruder", "owner_1", EndpointFilter::default())
            .await
            .unwrap_err(),
        WebhookError::Invalid(_)
    ));
    let redelivery = service
        .redeliver_delivery("admin", "owner_1", &delivery_id)
        .await
        .unwrap();
    let report = service
        .purge_deliveries(
            "admin",
            DeliveryRetentionPolicy::new()
                .endpoint(created.endpoint.id.clone())
                .keep_newest_per_endpoint(0),
        )
        .await
        .unwrap();
    assert_eq!(report.removed, 1);
    assert_eq!(report.retained_in_flight, 1);

    let events = sink.snapshot();
    let denied = events
        .iter()
        .find(|event| event.action == "webhook.admin.denied")
        .expect("denied audit event");
    assert_eq!(denied.outcome, AuditOutcome::Denied);
    assert_eq!(
        denied.metadata.get("action").map(String::as_str),
        Some("list_endpoints")
    );
    let redeliver = events
        .iter()
        .find(|event| event.action == "webhook.delivery.redeliver")
        .expect("redelivery audit event");
    assert_eq!(redeliver.outcome, AuditOutcome::Success);
    assert_eq!(redeliver.target.as_deref(), Some(delivery_id.as_str()));
    assert_eq!(
        redeliver.metadata.get("redelivery_id").map(String::as_str),
        Some(redelivery.id.as_str())
    );
    assert_eq!(
        redeliver.metadata.get("endpoint_id").map(String::as_str),
        Some(created.endpoint.id.as_str())
    );
    let retention = events
        .iter()
        .find(|event| event.action == "webhook.delivery.retention.apply")
        .expect("retention audit event");
    assert_eq!(retention.outcome, AuditOutcome::Success);
    assert_eq!(
        retention.metadata.get("removed").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        retention
            .metadata
            .get("retained_in_flight")
            .map(String::as_str),
        Some("1")
    );
    for event in &events {
        let serialized = serde_json::to_string(event).unwrap();
        assert!(!serialized.contains("audit_payload_secret"));
        assert!(!serialized.contains(&created.secret.secret));
    }
    upstream.shutdown().await.unwrap();
}
