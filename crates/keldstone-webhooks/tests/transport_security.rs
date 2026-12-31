mod common;

use std::time::Duration;

use common::{MockResponse, MockUpstream};
use http::StatusCode;
use keldstone_http_client::UrlPolicy;
use keldstone_jobs::{JobClient, JobFilter};
use keldstone_webhooks::{
    DEFAULT_QUEUE, DeliveryStatus, MemoryWebhookStore, NewWebhookEndpoint, WebhookConfig,
    WebhookDispatcher, WebhookEndpointUpdate, WebhookError, WebhookEvent, WebhookStore,
};
use serde_json::json;

fn loopback_config() -> WebhookConfig {
    WebhookConfig::default()
        .url_policy(UrlPolicy::public_only().allow_host("127.0.0.1"))
        .retry_backoff(Duration::from_millis(1))
        .max_attempts(1)
}

#[tokio::test]
async fn public_http_endpoint_is_rejected_by_default() {
    let dispatcher =
        WebhookDispatcher::memory_with_config(JobClient::memory(), WebhookConfig::default())
            .unwrap();
    let error = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "http://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::Invalid(_)));

    let https = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let update = dispatcher
        .update_endpoint(
            &https.endpoint.id,
            WebhookEndpointUpdate::default().url("http://example.com/hooks-updated"),
        )
        .await
        .unwrap_err();
    assert!(matches!(update, WebhookError::Invalid(_)));
    assert_eq!(
        dispatcher
            .endpoint(&https.endpoint.id)
            .await
            .unwrap()
            .unwrap()
            .url,
        "https://example.com/hooks"
    );
}

#[tokio::test]
async fn https_endpoint_is_accepted() {
    let dispatcher =
        WebhookDispatcher::memory_with_config(JobClient::memory(), WebhookConfig::default())
            .unwrap();
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    assert_eq!(created.endpoint.url, "https://example.com/hooks");
}

#[tokio::test]
async fn loopback_http_endpoints_are_accepted_and_still_deliver_with_an_allowlist() {
    let upstream = MockUpstream::start().await.unwrap();
    upstream.queue(MockResponse::new(StatusCode::OK));
    let dispatcher =
        WebhookDispatcher::memory_with_config(JobClient::memory(), loopback_config()).unwrap();
    for url in [
        "http://localhost:8080/hooks".to_owned(),
        "http://127.0.0.1:8080/hooks".to_owned(),
        "http://[::1]:8080/hooks".to_owned(),
        "http://[::ffff:127.0.0.1]:8080/hooks".to_owned(),
    ] {
        let created = dispatcher
            .create_endpoint(NewWebhookEndpoint::new("owner_1", url, ["invoice.paid"]))
            .await
            .unwrap();
        dispatcher
            .delete_endpoint(&created.endpoint.id)
            .await
            .unwrap();
    }
    assert!(matches!(
        dispatcher
            .create_endpoint(NewWebhookEndpoint::new(
                "owner_1",
                "http://127.0.0.1.example.com/hooks",
                ["invoice.paid"],
            ))
            .await
            .unwrap_err(),
        WebhookError::Invalid(_)
    ));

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
            json!({"invoice": "in_loopback"}),
        ))
        .await
        .unwrap();
    assert!(dispatcher.worker(()).run_once().await.unwrap());
    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::Succeeded);
    assert_eq!(upstream.requests().len(), 1);
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn explicit_insecure_http_opt_in_allows_public_http_endpoints() {
    let dispatcher = WebhookDispatcher::memory(JobClient::memory())
        .unwrap()
        .allow_insecure_http(true);
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "http://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    let updated = dispatcher
        .update_endpoint(
            &created.endpoint.id,
            WebhookEndpointUpdate::default().url("http://example.com/hooks-updated"),
        )
        .await
        .unwrap();
    assert_eq!(updated.url, "http://example.com/hooks-updated");
}

#[tokio::test]
async fn loopback_http_still_requires_the_url_policy() {
    let upstream = MockUpstream::start().await.unwrap();
    let dispatcher = WebhookDispatcher::memory_with_config(
        JobClient::memory(),
        WebhookConfig::default().max_attempts(1),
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
            json!({"invoice": "in_loopback"}),
        ))
        .await
        .unwrap();
    assert!(dispatcher.worker(()).run_once().await.unwrap());
    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::DeadLettered);
    assert_eq!(
        delivery.last_error.as_deref(),
        Some("outbound request URL is blocked by policy")
    );
    assert!(upstream.requests().is_empty());
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn delivery_rechecks_a_stored_public_http_endpoint() {
    let store = MemoryWebhookStore::new();
    let jobs = JobClient::memory();
    let dispatcher =
        WebhookDispatcher::new(store.clone(), jobs.clone(), WebhookConfig::default()).unwrap();
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://example.com/hooks",
            ["invoice.paid"],
        ))
        .await
        .unwrap();
    // Simulate a custom store or a row written before the HTTPS policy. The
    // dispatcher must not send a plaintext request even though the stored URL
    // bypassed creation/update validation.
    let mut stored = created.endpoint.clone();
    stored.url = "http://example.com/hooks".to_owned();
    store.update_endpoint(stored).await.unwrap();

    let deliveries = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_legacy"}),
        ))
        .await
        .unwrap();
    assert!(dispatcher.worker(()).run_once().await.unwrap());
    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::DeadLettered);
    assert_eq!(
        delivery.last_error.as_deref(),
        Some("webhook endpoint URL must use https for non-loopback destinations")
    );
    assert!(
        jobs.list(JobFilter {
            queue: Some(DEFAULT_QUEUE.to_owned()),
            status: None,
            limit: None,
        })
        .await
        .unwrap()
        .iter()
        .all(|job| job.status != keldstone_jobs::JobStatus::Failed),
        "the policy failure must not enter the retry loop"
    );
}

#[tokio::test]
async fn webhook_delivery_does_not_follow_redirects() {
    let upstream = MockUpstream::start().await.unwrap();
    let target = MockUpstream::start().await.unwrap();
    let mut redirect = MockResponse::new(StatusCode::FOUND);
    redirect.headers.push((
        "location".to_owned(),
        format!("{}/redirected", target.base_url()),
    ));
    upstream.queue(redirect);
    let dispatcher =
        WebhookDispatcher::memory_with_config(JobClient::memory(), loopback_config()).unwrap();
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
            json!({"invoice": "in_redirect"}),
        ))
        .await
        .unwrap();
    assert!(dispatcher.worker(()).run_once().await.unwrap());
    let delivery = dispatcher.delivery(&deliveries[0]).await.unwrap().unwrap();
    assert_eq!(delivery.status, DeliveryStatus::DeadLettered);
    assert_eq!(
        delivery.last_error.as_deref(),
        Some("outbound request URL is blocked by policy")
    );
    assert_eq!(upstream.requests().len(), 1);
    assert!(target.requests().is_empty());
    upstream.shutdown().await.unwrap();
    target.shutdown().await.unwrap();
}
