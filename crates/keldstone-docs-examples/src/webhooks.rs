//! Inbound signature verification and reliable outbound customer webhooks.
//!
//! Backs `docs/integrations.md#b2b-authentication-and-reliable-webhooks`,
//! `docs/recipes.md#durable-work-outbox-and-customer-webhooks`, and the
//! `keldstone-webhook`/`keldstone-webhooks` READMEs.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use keldstone::testing::TestClient;
use keldstone::{App, RawCtx, Text};
use keldstone_clock::{Clock, ManualClock};
use keldstone_http_client::UrlPolicy;
use keldstone_jobs::JobClient;
use keldstone_testkit::{MockResponse, MockUpstream, RecordedRequest};
use keldstone_webhook::{VerifiedWebhook, WebhookVerifier, timestamped_signature};
use keldstone_webhooks::{
    DeliveryStatus, NewWebhookEndpoint, SIGNATURE_HEADER, TIMESTAMP_HEADER, WebhookConfig,
    WebhookDispatcher, WebhookEvent,
};
use serde_json::json;

/// Shared secret used by the inbound webhook demo. Never do this in production.
pub const INBOUND_SECRET: &[u8] = b"keldstone-docs-inbound-secret";

async fn accept_webhook(ctx: RawCtx<()>) -> Text<String> {
    if ctx.extensions().get::<VerifiedWebhook>().is_some() {
        Text("accepted".to_owned())
    } else {
        Text("unverified".to_owned())
    }
}

/// Build the inbound webhook verification app.
///
/// Sign requests with [`timestamped_signature`] over
/// `x-keldstone-timestamp` and the exact body bytes.
pub fn inbound_app(clock: Arc<dyn Clock>) -> Result<App<()>, Box<dyn Error>> {
    let verifier = WebhookVerifier::new(INBOUND_SECRET.to_vec())
        .header(SIGNATURE_HEADER)
        .timestamp_header(TIMESTAMP_HEADER)
        .tolerance(Duration::from_secs(300))
        .max_seen(64)
        .with_clock(clock);
    let mut app = App::new(());
    app.group("/hooks", |hooks| {
        hooks.layer(verifier);
        hooks.post("/inbound").handle_raw(accept_webhook)?;
        Ok(())
    })?;
    Ok(app)
}

/// Run the inbound signature, replay, and timestamp-tolerance demo.
pub async fn inbound_demo() -> Result<(), Box<dyn Error>> {
    let clock = Arc::new(ManualClock::unix_epoch());
    let clock_trait: Arc<dyn Clock> = clock.clone();
    let app = inbound_app(clock_trait)?;
    let client = TestClient::new(app);

    let body = br#"{"event":"invoice.paid","id":"evt_1"}"#;
    let timestamp = clock.now_unix().to_string();
    let signature = timestamped_signature(INBOUND_SECRET, &timestamp, body);

    let accepted = client
        .post("/hooks/inbound")
        .header("content-type", "application/json")
        .header(TIMESTAMP_HEADER, &timestamp)
        .header(SIGNATURE_HEADER, &format!("sha256={signature}"))
        .body(body.to_vec())
        .send()
        .await?;
    if accepted.status().as_u16() != 200 || accepted.text()? != "accepted" {
        return Err(format!("valid webhook was rejected: {}", accepted.status()).into());
    }

    let replay = client
        .post("/hooks/inbound")
        .header("content-type", "application/json")
        .header(TIMESTAMP_HEADER, &timestamp)
        .header(SIGNATURE_HEADER, &format!("sha256={signature}"))
        .body(body.to_vec())
        .send()
        .await?;
    if replay.status().as_u16() != 401 {
        return Err(format!("replayed webhook returned {}", replay.status()).into());
    }

    let tampered = client
        .post("/hooks/inbound")
        .header("content-type", "application/json")
        .header(TIMESTAMP_HEADER, &timestamp)
        .header(SIGNATURE_HEADER, &format!("sha256={signature}"))
        .body(br#"{"event":"invoice.paid","id":"evt_2"}"#.to_vec())
        .send()
        .await?;
    if tampered.status().as_u16() != 401 {
        return Err(format!("tampered webhook returned {}", tampered.status()).into());
    }

    let stale_timestamp = "1000".to_owned();
    let stale_signature = timestamped_signature(INBOUND_SECRET, &stale_timestamp, body);
    let stale = client
        .post("/hooks/inbound")
        .header(TIMESTAMP_HEADER, &stale_timestamp)
        .header(SIGNATURE_HEADER, &format!("sha256={stale_signature}"))
        .body(body.to_vec())
        .send()
        .await?;
    if stale.status().as_u16() != 401 {
        return Err(format!("stale timestamp returned {}", stale.status()).into());
    }

    let missing_timestamp = client
        .post("/hooks/inbound")
        .header(SIGNATURE_HEADER, &format!("sha256={signature}"))
        .body(body.to_vec())
        .send()
        .await?;
    if missing_timestamp.status().as_u16() != 401 {
        return Err(format!("missing timestamp returned {}", missing_timestamp.status()).into());
    }

    Ok(())
}

fn header<'a>(request: &'a RecordedRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Run a reliable webhook delivery to a loopback mock upstream.
pub async fn outbound_demo() -> Result<(), Box<dyn Error>> {
    let upstream = MockUpstream::start().await?;
    upstream.queue(MockResponse::new(StatusCode::OK));

    let config = WebhookConfig::default()
        .url_policy(UrlPolicy::public_only().allow_host("127.0.0.1"))
        .retry_backoff(Duration::from_millis(1));
    let jobs = JobClient::memory();
    let dispatcher = WebhookDispatcher::memory_with_config(jobs, config)?;
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            format!("{}/hook", upstream.base_url()),
            ["invoice.paid"],
        ))
        .await?;
    // The raw secret is returned exactly once. Do not log it.
    let secret = created.secret.secret.clone();
    let event_id = "evt_docs_1";
    let event =
        WebhookEvent::new("owner_1", "invoice.paid", json!({"invoice": 42})).with_id(event_id);

    let deliveries = dispatcher.dispatch(event).await?;
    let worker = dispatcher.worker(());
    if !worker.run_once().await? {
        return Err("webhook worker did not claim the delivery job".into());
    }
    let delivery = dispatcher
        .delivery(&deliveries[0])
        .await?
        .ok_or("delivery record was not found")?;
    if delivery.status != DeliveryStatus::Succeeded
        || delivery.attempts != 1
        || delivery.last_status_code != Some(200)
    {
        return Err(format!(
            "unexpected delivery state: {:?} attempts={} status={:?}",
            delivery.status, delivery.attempts, delivery.last_status_code
        )
        .into());
    }

    let requests = upstream.requests();
    if requests.len() != 1 {
        return Err(format!("expected one outbound request, got {}", requests.len()).into());
    }
    let request = &requests[0];
    if request.method != "POST" || request.path != "/hook" {
        return Err(format!(
            "unexpected outbound request: {} {}",
            request.method, request.path
        )
        .into());
    }
    let timestamp = header(request, TIMESTAMP_HEADER).ok_or("missing timestamp header")?;
    let signature = header(request, SIGNATURE_HEADER).ok_or("missing signature header")?;
    if !signature.starts_with("sha256=") {
        return Err("signature header was not sha256-prefixed".into());
    }
    if !keldstone_webhook::verify_timestamped_signature(
        secret.as_bytes(),
        timestamp,
        &request.body,
        signature,
    ) {
        return Err("delivered webhook signature did not verify".into());
    }
    let payload: serde_json::Value = serde_json::from_slice(&request.body)?;
    if payload["id"] != event_id || payload["topic"] != "invoice.paid" {
        return Err("delivered webhook body had unexpected metadata".into());
    }

    upstream.shutdown().await?;
    Ok(())
}

/// Run both webhook demos and return a summary.
pub async fn run() -> Result<String, Box<dyn Error>> {
    inbound_demo().await?;
    outbound_demo().await?;
    Ok("inbound replay protection and signed outbound delivery verified".to_owned())
}
