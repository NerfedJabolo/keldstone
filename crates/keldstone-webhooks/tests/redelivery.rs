mod common;

use std::time::Duration;

use common::{MockResponse, MockUpstream, RecordedRequest};
use http::StatusCode;
use keldstone_http_client::UrlPolicy;
use keldstone_jobs::{JobClient, JobFilter, JobStatus};
use keldstone_webhook::verify_timestamped_signature;
use keldstone_webhooks::{
    DEFAULT_QUEUE, DeliveryFilter, DeliveryStatus, KEY_ID_HEADER, NewWebhookEndpoint,
    SIGNATURE_HEADER, TIMESTAMP_HEADER, WebhookConfig, WebhookDispatcher, WebhookEndpointUpdate,
    WebhookError, WebhookEvent,
};
use serde_json::json;

fn test_config() -> WebhookConfig {
    WebhookConfig::default()
        .url_policy(UrlPolicy::public_only().allow_host("127.0.0.1"))
        .retry_backoff(Duration::from_millis(1))
}

fn header<'a>(request: &'a RecordedRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn webhook_job_filter() -> JobFilter {
    JobFilter {
        queue: Some(DEFAULT_QUEUE.to_owned()),
        status: None,
        limit: None,
    }
}

#[tokio::test]
async fn redelivery_of_dead_lettered_delivery_creates_one_job_and_preserves_history() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::INTERNAL_SERVER_ERROR));
    upstream.queue(MockResponse::new(StatusCode::OK));
    let jobs = JobClient::memory();
    let config = test_config().max_attempts(1);
    let dispatcher = WebhookDispatcher::memory_with_config(jobs.clone(), config).unwrap();
    dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            format!("{}/hook", upstream.base_url()),
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let event = WebhookEvent::new("owner_1", "invoice.paid", json!({"invoice": "in_1"}));
    let event_id = event.id.clone();
    let deliveries = dispatcher.dispatch(event).await.unwrap();
    let original_id = deliveries[0].clone();
    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.unwrap());

    let original = dispatcher.delivery(&original_id).await.unwrap().unwrap();
    assert_eq!(original.status, DeliveryStatus::DeadLettered);
    assert_eq!(original.attempts, 1);
    assert_eq!(original.last_status_code, Some(500));
    assert_eq!(jobs.list(webhook_job_filter()).await.unwrap().len(), 1);
    assert_eq!(
        jobs.list(webhook_job_filter()).await.unwrap()[0].status,
        JobStatus::Failed
    );

    let redelivery = dispatcher.redeliver_delivery(&original_id).await.unwrap();
    assert_ne!(redelivery.id, original_id);
    assert_eq!(redelivery.endpoint_id, original.endpoint_id);
    assert_eq!(redelivery.event_id, event_id);
    assert_eq!(redelivery.topic, original.topic);
    assert_eq!(redelivery.payload, original.payload);
    assert_eq!(redelivery.status, DeliveryStatus::Queued);
    assert_eq!(redelivery.attempts, 0);
    assert!(redelivery.last_status_code.is_none());
    assert!(redelivery.last_error.is_none());
    assert!(redelivery.completed_at.is_none());
    assert!(redelivery.job_id.is_some());

    let jobs_after = jobs.list(webhook_job_filter()).await.unwrap();
    assert_eq!(jobs_after.len(), 2);
    let redelivery_job = jobs
        .get(redelivery.job_id.as_ref().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(redelivery_job.status, JobStatus::Queued);
    assert_eq!(
        jobs_after
            .iter()
            .filter(|job| job.status == JobStatus::Queued)
            .count(),
        1
    );
    let original_after = dispatcher.delivery(&original_id).await.unwrap().unwrap();
    assert_eq!(original_after, original);

    assert!(worker.run_once().await.unwrap());
    let redelivered = dispatcher.delivery(&redelivery.id).await.unwrap().unwrap();
    assert_eq!(redelivered.status, DeliveryStatus::Succeeded);
    assert_eq!(redelivered.attempts, 1);
    assert_eq!(redelivered.last_status_code, Some(200));
    let original_after = dispatcher.delivery(&original_id).await.unwrap().unwrap();
    assert_eq!(original_after.status, DeliveryStatus::DeadLettered);
    assert_eq!(original_after.attempts, 1);
    assert_eq!(upstream.requests().len(), 2);
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn redelivery_rejects_deliveries_that_are_still_in_flight() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::INTERNAL_SERVER_ERROR));
    let jobs = JobClient::memory();
    let config = test_config().max_attempts(5);
    let dispatcher = WebhookDispatcher::memory_with_config(jobs.clone(), config).unwrap();
    dispatcher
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
    let id = deliveries[0].clone();

    let queued_error = dispatcher.redeliver_delivery(&id).await.unwrap_err();
    assert!(matches!(queued_error, WebhookError::Conflict(_)));
    assert_eq!(
        dispatcher
            .deliveries(DeliveryFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );

    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.unwrap());
    let failed = dispatcher.delivery(&id).await.unwrap().unwrap();
    assert_eq!(failed.status, DeliveryStatus::Failed);
    let retrying_error = dispatcher.redeliver_delivery(&id).await.unwrap_err();
    assert!(matches!(retrying_error, WebhookError::Conflict(_)));
    assert_eq!(
        dispatcher
            .deliveries(DeliveryFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(jobs.list(webhook_job_filter()).await.unwrap().len(), 1);
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn redelivery_rejects_succeeded_and_missing_deliveries() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::OK));
    let dispatcher =
        WebhookDispatcher::memory_with_config(JobClient::memory(), test_config().max_attempts(1))
            .unwrap();
    dispatcher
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
    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.unwrap());
    let succeeded = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(succeeded.status, DeliveryStatus::Succeeded);
    let error = dispatcher
        .redeliver_delivery(&deliveries[0])
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::Invalid(_)));
    let missing = dispatcher
        .redeliver_delivery(&keldstone_webhooks::DeliveryId::from("wh_dlv_missing"))
        .await
        .unwrap_err();
    assert_eq!(missing, WebhookError::NotFound);
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn redelivery_requires_an_existing_enabled_endpoint() {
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
    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.unwrap());
    let original = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(original.status, DeliveryStatus::DeadLettered);

    dispatcher
        .set_endpoint_active(&created.endpoint.id, false)
        .await
        .unwrap();
    let disabled = dispatcher
        .redeliver_delivery(&deliveries[0])
        .await
        .unwrap_err();
    assert!(matches!(disabled, WebhookError::Conflict(_)));

    dispatcher
        .delete_endpoint(&created.endpoint.id)
        .await
        .unwrap();
    let deleted = dispatcher
        .redeliver_delivery(&deliveries[0])
        .await
        .unwrap_err();
    assert_eq!(deleted, WebhookError::NotFound);
    assert!(dispatcher.delivery(&deliveries[0]).await.unwrap().is_some());
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn redelivery_does_not_bypass_the_url_policy() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::OK));
    let dispatcher = WebhookDispatcher::memory_with_config(
        JobClient::memory(),
        WebhookConfig::default()
            .max_attempts(1)
            .retry_backoff(Duration::from_millis(1)),
    )
    .unwrap();
    dispatcher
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
    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.unwrap());
    let original = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(original.status, DeliveryStatus::DeadLettered);
    assert_eq!(
        original.last_error.as_deref(),
        Some("outbound request URL is blocked by policy")
    );

    let redelivery = dispatcher.redeliver_delivery(&deliveries[0]).await.unwrap();
    assert!(worker.run_once().await.unwrap());
    let redelivered = dispatcher.delivery(&redelivery.id).await.unwrap().unwrap();
    assert_eq!(redelivered.status, DeliveryStatus::DeadLettered);
    assert_eq!(
        redelivered.last_error.as_deref(),
        Some("outbound request URL is blocked by policy")
    );
    assert!(upstream.requests().is_empty());
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn redelivery_uses_the_current_endpoint_url_and_signing_secret() {
    let first = MockUpstream::start().await.unwrap();
    let second = MockUpstream::start().await.unwrap();
    first.queue(MockResponse::new(StatusCode::INTERNAL_SERVER_ERROR));
    second.queue(MockResponse::new(StatusCode::OK));
    let dispatcher =
        WebhookDispatcher::memory_with_config(JobClient::memory(), test_config().max_attempts(1))
            .unwrap();
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            format!("{}/hook", first.base_url()),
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
    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.unwrap());
    let original = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(original.status, DeliveryStatus::DeadLettered);

    dispatcher
        .update_endpoint(
            &created.endpoint.id,
            WebhookEndpointUpdate::default().url(format!("{}/hook", second.base_url())),
        )
        .await
        .unwrap();
    let rotated = dispatcher
        .rotate_secret(&created.endpoint.id)
        .await
        .unwrap();
    let redelivery = dispatcher.redeliver_delivery(&deliveries[0]).await.unwrap();
    assert!(worker.run_once().await.unwrap());
    let redelivered = dispatcher.delivery(&redelivery.id).await.unwrap().unwrap();
    assert_eq!(redelivered.status, DeliveryStatus::Succeeded);
    assert_eq!(first.requests().len(), 1);
    let requests = second.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.path, "/hook");
    let timestamp = header(request, TIMESTAMP_HEADER).unwrap();
    let signature = header(request, SIGNATURE_HEADER).unwrap();
    assert!(verify_timestamped_signature(
        rotated.secret.as_bytes(),
        timestamp,
        &request.body,
        signature
    ));
    assert_eq!(
        header(request, KEY_ID_HEADER),
        Some(rotated.key_id.as_str())
    );
    first.shutdown().await.unwrap();
    second.shutdown().await.unwrap();
}

#[tokio::test]
async fn redelivery_records_job_enqueue_failure_without_bypassing_the_error() {
    let jobs = JobClient::memory().with_max_payload_bytes(1);
    let dispatcher =
        WebhookDispatcher::memory_with_config(jobs.clone(), test_config().max_attempts(1)).unwrap();
    dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let dispatch_error = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_secret_payload"}),
        ))
        .await
        .unwrap_err();
    assert!(matches!(dispatch_error, WebhookError::Jobs(_)));
    let deliveries = dispatcher
        .deliveries(DeliveryFilter::default())
        .await
        .unwrap();
    assert_eq!(deliveries.len(), 1);
    let original = deliveries[0].clone();
    assert_eq!(original.status, DeliveryStatus::DeadLettered);
    assert!(original.job_id.is_none());

    let error = dispatcher
        .redeliver_delivery(&original.id)
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::Jobs(_)));
    assert!(!error.to_string().contains("in_secret_payload"));
    let deliveries = dispatcher
        .deliveries(DeliveryFilter::default())
        .await
        .unwrap();
    assert_eq!(deliveries.len(), 2);
    let failed_redelivery = deliveries
        .iter()
        .find(|delivery| delivery.id != original.id)
        .unwrap();
    assert_eq!(failed_redelivery.status, DeliveryStatus::DeadLettered);
    assert_eq!(failed_redelivery.attempts, 0);
    assert!(failed_redelivery.job_id.is_none());
    assert!(failed_redelivery.completed_at.is_some());
    assert_eq!(
        failed_redelivery.last_error.as_deref(),
        Some("webhook redelivery job could not be enqueued")
    );
    assert!(
        !failed_redelivery
            .last_error
            .as_deref()
            .unwrap()
            .contains("in_secret_payload")
    );
    let original_after = dispatcher.delivery(&original.id).await.unwrap().unwrap();
    assert_eq!(original_after, original);
    assert!(jobs.list(webhook_job_filter()).await.unwrap().is_empty());
}
