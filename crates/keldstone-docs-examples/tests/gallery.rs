//! Offline integration tests for the documented example gallery.

use keldstone_docs_examples::{
    adapters, auth, cache_lease, client_workflow, database, flags_i18n, http, jobs, mail,
    observability, orgs, webhooks,
};

#[tokio::test]
async fn core_http_sessions_csrf_and_static_files_run_offline() {
    let summary = http::run().await.expect("core HTTP demo");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn auth_router_lockout_step_up_and_localized_mail_run_offline() {
    let summary = auth::run().await.expect("auth demo");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn organizations_invitations_and_role_guards_run_offline() {
    let summary = orgs::run().await.expect("organization demo");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn memory_jobs_and_sqlite_outbox_run_offline() {
    let summary = jobs::run().await.expect("jobs demo");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn capture_mail_and_notifications_run_offline() {
    let summary = mail::run().await.expect("mail demo");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn inbound_verification_and_signed_outbound_webhooks_run_offline() {
    let summary = webhooks::run().await.expect("webhook demo");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn sqlx_migrations_rollback_and_cursor_pagination_run_offline() {
    let summary = database::run().await.expect("sqlx demo");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn cache_and_fenced_leases_use_manual_clock() {
    let summary = cache_lease::run().await.expect("cache/lease demo");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn runtime_flags_and_i18n_run_offline() {
    let summary = flags_i18n::run().await.expect("flags/i18n demo");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn metrics_health_and_ordered_shutdown_run_offline() {
    observability::endpoints_demo()
        .await
        .expect("metrics and health endpoints");
    let summary = observability::shutdown_demo(None)
        .await
        .expect("ordered shutdown");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn in_process_uds_tower_lambda_and_websocket_metadata_run_offline() {
    let summary = adapters::run().await.expect("adapter demo");
    assert!(summary.contains("verified"), "{summary}");
}

#[tokio::test]
async fn manifest_drift_and_generated_client_round_trip_run_offline() {
    let summary = client_workflow::run()
        .await
        .expect("client generator workflow");
    assert!(summary.contains("passed"), "{summary}");
}

#[test]
fn generated_client_contract_has_declared_errors() {
    let manifest = client_workflow::validate_contract().expect("checked-in manifest matches");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest JSON");
    assert_eq!(value["version"], 6);
    assert_eq!(value["routes"].as_array().map(Vec::len), Some(2));
    assert!(
        value["routes"]
            .as_array()
            .expect("routes")
            .iter()
            .all(|route| route["errors"]
                .as_array()
                .is_some_and(|errors| errors.len() == 3))
    );
}
