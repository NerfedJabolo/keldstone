mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{MockResponse, MockUpstream, RecordedRequest};
use http::StatusCode;
use keldstone_clock::ManualClock;
use keldstone_http_client::UrlPolicy;
use keldstone_jobs::{JobClient, JobStatus};
use keldstone_webhook::verify_timestamped_signature;
use keldstone_webhooks::{
    AUTO_DISABLED_REASON, DeliveryFilter, DeliveryStatus, EndpointFilter, KEY_ID_HEADER,
    NewWebhookEndpoint, PREVIOUS_KEY_ID_HEADER, PREVIOUS_SIGNATURE_HEADER, SIGNATURE_HEADER,
    TIMESTAMP_HEADER, WebhookConfig, WebhookDispatcher, WebhookEndpointUpdate, WebhookError,
    WebhookEvent,
};
use serde_json::{Value, json};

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

#[tokio::test]
async fn creates_endpoint_rotates_secret_and_signs_deliveries() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::OK));
    upstream.queue(MockResponse::new(StatusCode::OK));
    let dispatcher =
        WebhookDispatcher::memory_with_config(JobClient::memory(), test_config()).unwrap();
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            format!("{}/hook", upstream.base_url()),
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    assert!(created.endpoint.is_enabled());
    assert_eq!(
        created.endpoint.secret_keys,
        vec![created.secret.key_id.clone()]
    );
    let old_secret = created.secret.secret.clone();
    assert!(!old_secret.is_empty());
    let created_debug = format!("{created:?}");
    assert!(!created_debug.contains(&old_secret));

    let new_secret = dispatcher
        .rotate_secret(&created.endpoint.id)
        .await
        .unwrap();
    assert_ne!(new_secret.key_id, created.secret.key_id);
    assert_ne!(new_secret.secret, old_secret);
    let rotated = dispatcher
        .endpoint(&created.endpoint.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        rotated.secret_keys,
        vec![new_secret.key_id.clone(), created.secret.key_id.clone()]
    );

    let event = WebhookEvent::new("owner_1", "invoice.paid", json!({"invoice": "in_1"}));
    let event_id = event.id.clone();
    assert!(!format!("{event:?}").contains("in_1"));
    let deliveries = dispatcher.dispatch(event).await.unwrap();
    assert_eq!(deliveries.len(), 1);
    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.unwrap());

    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::Succeeded);
    assert_eq!(delivery.attempts, 1);
    assert_eq!(delivery.last_status_code, Some(200));
    assert_eq!(delivery.event_id, event_id);
    assert!(!format!("{delivery:?}").contains("in_1"));

    let requests = upstream.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/hook");
    let timestamp = header(request, TIMESTAMP_HEADER).unwrap();
    let signature = header(request, SIGNATURE_HEADER).unwrap();
    let previous_signature = header(request, PREVIOUS_SIGNATURE_HEADER).unwrap();
    assert!(signature.starts_with("sha256="));
    assert!(previous_signature.starts_with("sha256="));
    assert_eq!(
        header(request, KEY_ID_HEADER),
        Some(new_secret.key_id.as_str())
    );
    assert_eq!(
        header(request, PREVIOUS_KEY_ID_HEADER),
        Some(created.secret.key_id.as_str())
    );
    assert!(verify_timestamped_signature(
        new_secret.secret.as_bytes(),
        timestamp,
        &request.body,
        signature
    ));
    assert!(verify_timestamped_signature(
        old_secret.as_bytes(),
        timestamp,
        &request.body,
        previous_signature
    ));
    assert!(!verify_timestamped_signature(
        old_secret.as_bytes(),
        timestamp,
        &request.body,
        signature
    ));
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["id"], event_id);
    assert_eq!(body["topic"], "invoice.paid");
    assert_eq!(body["data"]["invoice"], "in_1");

    dispatcher
        .revoke_secret(&created.endpoint.id, &created.secret.key_id)
        .await
        .unwrap();
    let revoked = dispatcher
        .endpoint(&created.endpoint.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revoked.secret_keys, vec![new_secret.key_id.clone()]);

    let deliveries = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_2"}),
        ))
        .await
        .unwrap();
    assert!(worker.run_once().await.unwrap());
    let request = &upstream.requests()[1];
    assert!(header(request, PREVIOUS_SIGNATURE_HEADER).is_none());
    assert!(header(request, PREVIOUS_KEY_ID_HEADER).is_none());
    let timestamp = header(request, TIMESTAMP_HEADER).unwrap();
    let signature = header(request, SIGNATURE_HEADER).unwrap();
    assert!(verify_timestamped_signature(
        new_secret.secret.as_bytes(),
        timestamp,
        &request.body,
        signature
    ));
    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::Succeeded);

    let error = dispatcher
        .revoke_secret(&created.endpoint.id, &new_secret.key_id)
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::Invalid(_)));
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn loopback_is_blocked_by_default() {
    let upstream = MockUpstream::start().await.unwrap();
    let jobs = JobClient::memory();
    let dispatcher = WebhookDispatcher::memory(jobs.clone()).unwrap();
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

    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::Failed);
    assert_eq!(delivery.attempts, 1);
    assert_eq!(
        delivery.last_error.as_deref(),
        Some("outbound request URL is blocked by policy")
    );
    let job_id = delivery.job_id.clone().unwrap();
    assert_eq!(
        jobs.get(&job_id).await.unwrap().unwrap().status,
        JobStatus::Queued
    );
    let endpoint = dispatcher
        .endpoint(&created.endpoint.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(endpoint.consecutive_failures, 1);
    assert!(endpoint.is_enabled());
    assert!(upstream.requests().is_empty());
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_attempts_retry_through_jobs_until_success() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream
        .queue(MockResponse::new(StatusCode::INTERNAL_SERVER_ERROR).text("response body secret"));
    upstream.queue(MockResponse::new(StatusCode::OK));
    let config = test_config()
        .max_attempts(3)
        .retry_backoff(Duration::from_millis(1));
    let jobs = JobClient::memory();
    let dispatcher = WebhookDispatcher::memory_with_config(jobs.clone(), config).unwrap();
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

    let failed = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(failed.status, DeliveryStatus::Failed);
    assert_eq!(failed.attempts, 1);
    assert_eq!(failed.last_status_code, Some(500));
    assert_eq!(
        failed.last_error.as_deref(),
        Some("webhook endpoint returned HTTP 500")
    );
    assert!(!failed.last_error.as_deref().unwrap().contains("secret"));
    let job_id = failed.job_id.clone().unwrap();
    assert_eq!(
        jobs.get(&job_id).await.unwrap().unwrap().status,
        JobStatus::Queued
    );
    let endpoint = dispatcher
        .endpoint(&created.endpoint.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(endpoint.consecutive_failures, 1);

    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(worker.run_once().await.unwrap());
    let succeeded = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(succeeded.status, DeliveryStatus::Succeeded);
    assert_eq!(succeeded.attempts, 2);
    assert_eq!(succeeded.last_status_code, Some(200));
    assert!(succeeded.last_error.is_none());
    assert!(succeeded.completed_at.is_some());
    assert_eq!(
        jobs.get(&job_id).await.unwrap().unwrap().status,
        JobStatus::Completed
    );
    let endpoint = dispatcher
        .endpoint(&created.endpoint.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(endpoint.consecutive_failures, 0);
    let requests = upstream.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, requests[1].body);
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn exhausted_attempts_mark_the_delivery_dead_lettered() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::INTERNAL_SERVER_ERROR));
    upstream.queue(MockResponse::new(StatusCode::INTERNAL_SERVER_ERROR));
    let config = test_config()
        .max_attempts(2)
        .max_consecutive_failures(10)
        .retry_backoff(Duration::from_millis(1));
    let jobs = JobClient::memory();
    let dispatcher = WebhookDispatcher::memory_with_config(jobs.clone(), config).unwrap();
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
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(worker.run_once().await.unwrap());

    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::DeadLettered);
    assert_eq!(delivery.attempts, 2);
    assert_eq!(delivery.last_status_code, Some(500));
    assert!(delivery.completed_at.is_some());
    let job_id = delivery.job_id.clone().unwrap();
    assert_eq!(
        jobs.get(&job_id).await.unwrap().unwrap().status,
        JobStatus::Failed
    );
    let endpoint = dispatcher
        .endpoint(&created.endpoint.id)
        .await
        .unwrap()
        .unwrap();
    assert!(endpoint.is_enabled());
    assert_eq!(endpoint.consecutive_failures, 2);
    assert!(!worker.run_once().await.unwrap());
    assert_eq!(upstream.requests().len(), 2);
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn consecutive_failures_auto_disable_and_reenable_endpoint() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::INTERNAL_SERVER_ERROR));
    upstream.queue(MockResponse::new(StatusCode::INTERNAL_SERVER_ERROR));
    upstream.queue(MockResponse::new(StatusCode::OK));
    let config = test_config()
        .max_attempts(5)
        .max_consecutive_failures(2)
        .retry_backoff(Duration::from_millis(1));
    let jobs = JobClient::memory();
    let dispatcher = WebhookDispatcher::memory_with_config(jobs.clone(), config).unwrap();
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
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(worker.run_once().await.unwrap());

    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::DeadLettered);
    assert_eq!(delivery.attempts, 2);
    assert_eq!(
        jobs.get(&delivery.job_id.clone().unwrap())
            .await
            .unwrap()
            .unwrap()
            .status,
        JobStatus::Completed
    );
    let endpoint = dispatcher
        .endpoint(&created.endpoint.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!endpoint.is_enabled());
    assert!(!endpoint.active);
    assert_eq!(
        endpoint.disabled_reason.as_deref(),
        Some(AUTO_DISABLED_REASON)
    );
    assert!(endpoint.disabled_at.is_some());
    assert_eq!(endpoint.consecutive_failures, 2);

    let none = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_2"}),
        ))
        .await
        .unwrap();
    assert!(none.is_empty());
    assert!(!worker.run_once().await.unwrap());

    let enabled = dispatcher
        .set_endpoint_active(&created.endpoint.id, true)
        .await
        .unwrap();
    assert!(enabled.is_enabled());
    assert_eq!(enabled.consecutive_failures, 0);
    assert!(enabled.disabled_reason.is_none());
    assert!(enabled.disabled_at.is_none());

    let deliveries = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_3"}),
        ))
        .await
        .unwrap();
    assert_eq!(deliveries.len(), 1);
    assert!(worker.run_once().await.unwrap());
    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::Succeeded);
    let endpoint = dispatcher
        .endpoint(&created.endpoint.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(endpoint.consecutive_failures, 0);
    assert_eq!(upstream.requests().len(), 3);
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn response_bodies_are_bounded_and_not_echoed_in_errors() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::OK).text("0123456789"));
    let config = test_config()
        .max_attempts(2)
        .max_response_bytes(8)
        .retry_backoff(Duration::from_millis(1));
    let dispatcher = WebhookDispatcher::memory_with_config(JobClient::memory(), config).unwrap();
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

    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        delivery.last_error.as_deref(),
        Some("outbound response exceeded the 8-byte limit")
    );
    assert!(
        !delivery
            .last_error
            .as_deref()
            .unwrap()
            .contains("0123456789")
    );
    let endpoint = dispatcher
        .endpoint(&created.endpoint.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(endpoint.consecutive_failures, 1);
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn previous_secret_expires_after_its_grace_period() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::OK));
    let clock = Arc::new(ManualClock::unix_epoch());
    let config = test_config()
        .secret_grace(Duration::from_secs(60))
        .max_attempts(1);
    let dispatcher = WebhookDispatcher::memory_with_config(JobClient::memory(), config)
        .unwrap()
        .with_clock(clock.clone());
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            format!("{}/hook", upstream.base_url()),
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let new_secret = dispatcher
        .rotate_secret(&created.endpoint.id)
        .await
        .unwrap();
    clock.advance(Duration::from_secs(61));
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
    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::Succeeded);
    let request = &upstream.requests()[0];
    assert!(header(request, PREVIOUS_SIGNATURE_HEADER).is_none());
    assert!(header(request, PREVIOUS_KEY_ID_HEADER).is_none());
    let timestamp = header(request, TIMESTAMP_HEADER).unwrap();
    let signature = header(request, SIGNATURE_HEADER).unwrap();
    assert!(verify_timestamped_signature(
        new_secret.secret.as_bytes(),
        timestamp,
        &request.body,
        signature
    ));
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn validates_input_and_filters_queries() {
    let config = test_config().max_payload_bytes(24);
    let dispatcher = WebhookDispatcher::memory_with_config(JobClient::memory(), config).unwrap();
    assert!(matches!(
        dispatcher
            .create_endpoint(NewWebhookEndpoint::new(
                "owner_1",
                "ftp://example.com/hook",
                ["invoice.paid"]
            ))
            .await
            .unwrap_err(),
        WebhookError::Invalid(_)
    ));
    assert!(matches!(
        dispatcher
            .create_endpoint(NewWebhookEndpoint::new(
                "owner_1",
                "https://example.com/hook",
                Vec::<String>::new()
            ))
            .await
            .unwrap_err(),
        WebhookError::Invalid(_)
    ));

    let first = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/a",
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let second = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_2",
            "https://example.com/b",
            ["*"],
        ))
        .await
        .unwrap();
    let updated = dispatcher
        .update_endpoint(
            &first.endpoint.id,
            WebhookEndpointUpdate::default().subscribed_topics(["invoice.paid", "invoice.failed"]),
        )
        .await
        .unwrap();
    assert_eq!(updated.subscribed_topics.len(), 2);

    let owner = dispatcher
        .endpoints(EndpointFilter::owner("owner_1").active())
        .await
        .unwrap();
    assert_eq!(owner.len(), 1);
    let topic = dispatcher
        .endpoints(EndpointFilter::default().topic("invoice.paid"))
        .await
        .unwrap();
    assert_eq!(topic.len(), 2);

    let deliveries = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_1"}),
        ))
        .await
        .unwrap();
    assert_eq!(deliveries.len(), 1);
    let endpoint_deliveries = dispatcher
        .deliveries(DeliveryFilter::default().endpoint(first.endpoint.id.clone()))
        .await
        .unwrap();
    assert_eq!(endpoint_deliveries.len(), 1);
    assert_eq!(endpoint_deliveries[0].status, DeliveryStatus::Queued);
    let queued = dispatcher
        .deliveries(DeliveryFilter::default().status(DeliveryStatus::Queued))
        .await
        .unwrap();
    assert_eq!(queued.len(), 1);

    let error = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_2",
            "invoice.paid",
            json!({"big": "01234567890123456789"}),
        ))
        .await
        .unwrap_err();
    assert_eq!(error, WebhookError::PayloadTooLarge { limit: 24 });

    dispatcher
        .delete_endpoint(&second.endpoint.id)
        .await
        .unwrap();
    assert!(
        dispatcher
            .endpoint(&second.endpoint.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        dispatcher
            .delete_endpoint(&second.endpoint.id)
            .await
            .unwrap_err(),
        WebhookError::NotFound
    ));
}
