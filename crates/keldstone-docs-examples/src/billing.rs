//! Provider-style billing webhook ingestion and idempotent entitlement sync.
//!
//! This example models the application-owned boundary described in
//! `docs/billing.md`: exact-body signature verification, a durable provider
//! event id, a transactional outbox job, and an idempotent entitlement upsert.
//! It uses an in-memory SQLite database and a fixed signing secret for
//! demonstration only.

use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::StatusCode;
use keldstone::testing::TestClient;
use keldstone::{App, RawCtx, Response};
use keldstone_clock::{Clock, ManualClock};
use keldstone_jobs::{JobOptions, OutboxRegistry, Worker, enqueue_sqlite_transaction};
use keldstone_webhook::{timestamped_signature, verify_timestamped_signature};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use sqlx::sqlite::SqlitePoolOptions;

const PROVIDER: &str = "stripe";
const SECRET: &[u8] = b"docs-billing-secret";
const TOPIC: &str = "billing.entitlement.sync";

struct BillingState {
    pool: SqlitePool,
    clock: Arc<dyn Clock>,
}

#[derive(Debug, Deserialize)]
struct BillingEvent {
    id: String,
    #[serde(rename = "type")]
    event_type: String,
    organization_id: String,
    plan: String,
    status: String,
    current_period_end: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BillingSync {
    provider_event_id: String,
    organization_id: String,
    plan: String,
    status: String,
    current_period_end: i64,
}

fn unix_millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

/// Verify the exact-body signature for the Stripe-style `t=...,v1=...` header.
fn stripe_signature_valid(secret: &[u8], header: &str, body: &[u8]) -> bool {
    let mut timestamp = None;
    let mut signatures = Vec::new();
    for part in header.split(',') {
        let Some((name, value)) = part.trim().split_once('=') else {
            return false;
        };
        match name {
            "t" => timestamp = Some(value),
            "v1" => signatures.push(value),
            _ => {}
        }
    }
    let Some(timestamp) = timestamp else {
        return false;
    };
    signatures
        .iter()
        .any(|signature| verify_timestamped_signature(secret, timestamp, body, signature))
}

async fn ingest(state: &BillingState, event: BillingEvent) -> Result<(), sqlx::Error> {
    let mut transaction = state.pool.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO billing_events (provider, event_id, event_type, received_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT (provider, event_id) DO NOTHING",
    )
    .bind(PROVIDER)
    .bind(&event.id)
    .bind(&event.event_type)
    .bind(unix_millis(state.clock.now()))
    .execute(&mut *transaction)
    .await?;
    if inserted.rows_affected() == 1 {
        let options = JobOptions {
            unique_key: Some(format!("billing:stripe:{}", event.id)),
            unique_for: Some(Duration::from_secs(7 * 24 * 3600)),
            ..JobOptions::default()
        };
        enqueue_sqlite_transaction(
            &mut transaction,
            TOPIC,
            &BillingSync {
                provider_event_id: event.id,
                organization_id: event.organization_id,
                plan: event.plan,
                status: event.status,
                current_period_end: event.current_period_end,
            },
            options,
        )
        .await
        .map_err(|_| sqlx::Error::Protocol("billing outbox enqueue failed".to_owned()))?;
    }
    transaction.commit().await?;
    Ok(())
}

async fn stripe_webhook(ctx: RawCtx<Arc<BillingState>>) -> Response {
    let Some(header) = ctx
        .request
        .headers
        .get("stripe-signature")
        .and_then(|value| value.to_str().ok())
    else {
        return Response::empty(StatusCode::BAD_REQUEST);
    };
    if !stripe_signature_valid(SECRET, header, &ctx.request.body) {
        return Response::empty(StatusCode::UNAUTHORIZED);
    }
    let Ok(event) = serde_json::from_slice::<BillingEvent>(&ctx.request.body) else {
        return Response::empty(StatusCode::BAD_REQUEST);
    };
    if event.id.is_empty() || event.organization_id.is_empty() {
        return Response::empty(StatusCode::BAD_REQUEST);
    }
    match ingest(ctx.state().as_ref(), event).await {
        Ok(()) => Response::empty(StatusCode::NO_CONTENT),
        Err(_) => Response::empty(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// Run the authenticated webhook, transactional ingestion, job, and entitlement
/// verification flow.
pub async fn billing_demo() -> Result<String, Box<dyn Error>> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await?;
    keldstone_jobs::setup_sqlite(&pool).await?;
    sqlx::query(
        "CREATE TABLE billing_events (
            provider TEXT NOT NULL,
            event_id TEXT NOT NULL,
            event_type TEXT NOT NULL,
            received_at BIGINT NOT NULL,
            PRIMARY KEY (provider, event_id)
        )",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE TABLE org_entitlements (
            organization_id TEXT PRIMARY KEY,
            plan TEXT NOT NULL,
            status TEXT NOT NULL,
            current_period_end BIGINT,
            last_provider_event_id TEXT NOT NULL
        )",
    )
    .execute(&pool)
    .await?;

    let manual = Arc::new(ManualClock::unix_epoch());
    let clock: Arc<dyn Clock> = manual.clone();
    let state = Arc::new(BillingState {
        pool: pool.clone(),
        clock: Arc::clone(&clock),
    });

    let mut app = App::new(Arc::clone(&state));
    app.post("/hooks/stripe").handle_raw(stripe_webhook)?;

    let jobs = keldstone_jobs::JobClient::sqlite(pool.clone());
    let registry = OutboxRegistry::<Arc<BillingState>>::new().register(
        TOPIC,
        |ctx, event: BillingSync| async move {
            sqlx::query(
                "INSERT INTO org_entitlements
                   (organization_id, plan, status, current_period_end, last_provider_event_id)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (organization_id) DO UPDATE SET
                   plan = excluded.plan,
                   status = excluded.status,
                   current_period_end = excluded.current_period_end,
                   last_provider_event_id = excluded.last_provider_event_id",
            )
            .bind(&event.organization_id)
            .bind(&event.plan)
            .bind(&event.status)
            .bind(event.current_period_end)
            .bind(&event.provider_event_id)
            .execute(&ctx.state().pool)
            .await?;
            Ok(())
        },
    )?;
    let worker = registry.mount(Worker::new(jobs, Arc::clone(&state)));

    let client = TestClient::new(app);
    let body = serde_json::to_vec(&serde_json::json!({
        "id": "evt_billing_1",
        "type": "customer.subscription.updated",
        "organization_id": "org_1",
        "plan": "pro",
        "status": "active",
        "current_period_end": 1_800_000_000
    }))?;
    let timestamp = clock.now_unix().to_string();
    let signature = timestamped_signature(SECRET, &timestamp, &body);
    let header = format!("t={timestamp},v1={signature}");

    for _ in 0..2 {
        let response = client
            .post("/hooks/stripe")
            .header("content-type", "application/json")
            .header("stripe-signature", &header)
            .body(body.clone())
            .send()
            .await?;
        if response.status() != StatusCode::NO_CONTENT {
            return Err(format!("billing webhook returned {}", response.status()).into());
        }
    }
    if !worker.run_once().await? {
        return Err("billing sync job was not queued".into());
    }

    let entitlement: Option<(String, String, String)> = sqlx::query_as(
        "SELECT plan, status, last_provider_event_id
         FROM org_entitlements WHERE organization_id = ?",
    )
    .bind("org_1")
    .fetch_optional(&pool)
    .await?;
    let Some((plan, status, event_id)) = entitlement else {
        return Err("billing entitlement was not materialized".into());
    };
    if plan != "pro" || status != "active" || event_id != "evt_billing_1" {
        return Err("billing entitlement had unexpected state".into());
    }
    let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM billing_events")
        .fetch_one(&pool)
        .await?;
    if events != 1 {
        return Err(format!("duplicate provider event was recorded: {events}").into());
    }
    Ok("verified signature, deduplicated billing event, and synced entitlement".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn billing_webhook_is_authenticated_and_idempotent() {
        let summary = billing_demo().await.expect("billing demo");
        assert!(summary.contains("deduplicated"));
    }
}
