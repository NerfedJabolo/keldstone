#![cfg(feature = "sqlite")]

mod common;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::{MockResponse, MockUpstream, RecordedRequest};
use http::StatusCode;
use keldstone_http_client::UrlPolicy;
use keldstone_jobs::JobClient;
use keldstone_webhook::verify_timestamped_signature;
use keldstone_webhooks::{
    DeliveryStatus, EncryptionKeyId, EncryptionKeyState, EndpointId, NewWebhookEndpoint,
    SIGNATURE_HEADER, SecretCipher, SecretKeyId, SecretRotation, SqlxWebhookStore,
    TIMESTAMP_HEADER, WebhookConfig, WebhookDispatcher, WebhookEndpoint, WebhookError,
    WebhookEvent, WebhookSecret, WebhookSecretKeyRing, WebhookStore, setup_sqlite,
};
use serde_json::json;
use sqlx::SqlitePool;
use sqlx::sqlite::SqlitePoolOptions;

const KEY_V1: [u8; 32] = [11; 32];
const KEY_V2: [u8; 32] = [22; 32];

fn key_id(value: &str) -> EncryptionKeyId {
    EncryptionKeyId::new(value).expect("valid encryption key id")
}

fn timestamp(offset_nanos: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_nanos(1_700_000_000_123_456_789 + offset_nanos)
}

fn secret(key_id: &str, secret: &str, created_at: SystemTime) -> WebhookSecret {
    WebhookSecret {
        key_id: SecretKeyId::from(key_id),
        secret: secret.to_owned(),
        created_at,
        retired_at: None,
        revoked_at: None,
    }
}

fn endpoint(secret_key_id: &SecretKeyId) -> WebhookEndpoint {
    WebhookEndpoint {
        id: EndpointId::generate(),
        owner_id: "owner_1".to_owned(),
        url: "https://example.com/hooks".to_owned(),
        subscribed_topics: vec!["invoice.paid".to_owned()],
        active: true,
        secret_keys: vec![secret_key_id.clone()],
        consecutive_failures: 0,
        disabled_at: None,
        disabled_reason: None,
        created_at: timestamp(0),
        updated_at: timestamp(0),
    }
}

async fn pool() -> SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    setup_sqlite(&pool).await.expect("webhook schema");
    pool
}

async fn raw_material(pool: &SqlitePool, key_id: &SecretKeyId) -> String {
    sqlx::query_scalar::<_, String>(
        "SELECT secret_material FROM keldstone_webhook_secrets WHERE key_id = ?",
    )
    .bind(key_id.as_str())
    .fetch_one(pool)
    .await
    .expect("raw secret material")
}

async fn set_raw_material(pool: &SqlitePool, key_id: &SecretKeyId, material: &str) {
    let result =
        sqlx::query("UPDATE keldstone_webhook_secrets SET secret_material = ? WHERE key_id = ?")
            .bind(material)
            .bind(key_id.as_str())
            .execute(pool)
            .await
            .expect("update raw secret material");
    assert_eq!(result.rows_affected(), 1);
}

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
async fn sqlite_encrypts_secret_material_on_insert_update_and_rotation() {
    let pool = pool().await;
    let store = SqlxWebhookStore::new(pool.clone())
        .with_secret_key_ring(WebhookSecretKeyRing::new(key_id("v1"), KEY_V1));
    let original = secret("wh_sk_sqlite", "sqlite-signing-secret", timestamp(0));
    store.insert_secret(original.clone()).await.expect("insert");

    let stored = raw_material(&pool, &original.key_id).await;
    assert!(stored.starts_with("keldstone-whsec:v1:"));
    assert!(!stored.contains("sqlite-signing-secret"));
    assert_eq!(
        store
            .get_secret(&original.key_id)
            .await
            .expect("get")
            .expect("row"),
        original,
        "WebhookSecret.secret stays plaintext in memory"
    );

    let mut updated = original.clone();
    updated.retired_at = Some(timestamp(10));
    store
        .update_secret(updated.clone())
        .await
        .expect("update metadata");
    let reencrypted = raw_material(&pool, &original.key_id).await;
    assert_ne!(stored, reencrypted, "updates use a fresh nonce");
    assert!(!reencrypted.contains("sqlite-signing-secret"));
    assert_eq!(
        store
            .get_secret(&original.key_id)
            .await
            .expect("get updated"),
        Some(updated.clone())
    );

    let endpoint = endpoint(&original.key_id);
    let endpoint_id = endpoint.id.clone();
    store
        .insert_endpoint(endpoint)
        .await
        .expect("insert endpoint");
    let new_secret = secret("wh_sk_sqlite_new", "sqlite-new-secret", timestamp(20));
    let rotated = store
        .rotate_endpoint_secret(SecretRotation {
            endpoint_id: endpoint_id.clone(),
            expected_current: Some(original.key_id.clone()),
            new_secret: new_secret.clone(),
            grace: Duration::from_secs(60),
            now: timestamp(20),
        })
        .await
        .expect("rotate endpoint secret");
    assert_eq!(
        rotated.secret_keys,
        vec![new_secret.key_id.clone(), original.key_id.clone()]
    );
    let stored_new = raw_material(&pool, &new_secret.key_id).await;
    assert!(stored_new.starts_with("keldstone-whsec:v1:"));
    assert!(!stored_new.contains("sqlite-new-secret"));
    assert_eq!(
        store
            .get_secret(&new_secret.key_id)
            .await
            .expect("get rotated"),
        Some(new_secret)
    );
    let mut retired_previous = updated.clone();
    retired_previous.retired_at = Some(timestamp(20) + Duration::from_secs(60));
    assert_eq!(
        store
            .get_secret(&original.key_id)
            .await
            .expect("get previous"),
        Some(retired_previous)
    );
}

#[tokio::test]
async fn sqlite_legacy_plaintext_rows_require_explicit_mode_and_rewrap() {
    let pool = pool().await;
    let legacy = secret("wh_sk_legacy", "legacy-sqlite-secret", timestamp(0));
    let plaintext_store = SqlxWebhookStore::new(pool.clone());
    plaintext_store
        .insert_secret(legacy.clone())
        .await
        .expect("insert plaintext");
    assert_eq!(
        raw_material(&pool, &legacy.key_id).await,
        "legacy-sqlite-secret",
        "stores without a cipher keep raw legacy behavior"
    );

    let store = SqlxWebhookStore::new(pool.clone())
        .with_secret_key_ring(WebhookSecretKeyRing::new(key_id("v1"), KEY_V1));
    let error = store
        .get_secret(&legacy.key_id)
        .await
        .expect_err("plaintext is not accepted without legacy mode");
    assert!(error.to_string().contains("not encrypted"));
    let report = store.rewrap_secrets().await.expect("rewrap report");
    assert_eq!(report.scanned, 1);
    assert_eq!(report.failed, 1);
    assert_eq!(
        raw_material(&pool, &legacy.key_id).await,
        "legacy-sqlite-secret"
    );

    store
        .set_secret_legacy_plaintext(true)
        .expect("enable legacy mode");
    assert_eq!(
        store.get_secret(&legacy.key_id).await.expect("legacy get"),
        Some(legacy.clone())
    );
    // New writes are encrypted while legacy reading is enabled.
    let new_secret = secret("wh_sk_new", "new-sqlite-secret", timestamp(10));
    store
        .insert_secret(new_secret.clone())
        .await
        .expect("insert encrypted");
    assert!(
        raw_material(&pool, &new_secret.key_id)
            .await
            .starts_with("keldstone-whsec:v1:")
    );

    let report = store.rewrap_secrets().await.expect("rewrap");
    assert_eq!(report.scanned, 2);
    assert_eq!(report.rewrapped, 1);
    assert_eq!(report.unchanged, 1);
    assert_eq!(report.failed, 0);
    let rewrapped = raw_material(&pool, &legacy.key_id).await;
    assert!(rewrapped.starts_with("keldstone-whsec:v1:"));
    assert!(!rewrapped.contains("legacy-sqlite-secret"));

    store
        .set_secret_legacy_plaintext(false)
        .expect("disable legacy mode");
    assert_eq!(
        store
            .get_secret(&legacy.key_id)
            .await
            .expect("rewrapped legacy row"),
        Some(legacy)
    );
    let report = store.rewrap_secrets().await.expect("idempotent rewrap");
    assert_eq!(report.rewrapped, 0);
    assert_eq!(report.unchanged, 2);
}

#[tokio::test]
async fn sqlite_encryption_key_rotation_and_retirement_are_observed_per_row() {
    let pool = pool().await;
    let store = SqlxWebhookStore::new(pool.clone())
        .with_secret_key_ring(WebhookSecretKeyRing::new(key_id("v1"), KEY_V1));
    let first = secret("wh_sk_first", "first-sqlite-secret", timestamp(0));
    let second = secret("wh_sk_second", "second-sqlite-secret", timestamp(1));
    store
        .insert_secret(first.clone())
        .await
        .expect("insert first");
    store
        .insert_secret(second.clone())
        .await
        .expect("insert second");

    store
        .add_secret_encryption_key(key_id("v2"), KEY_V2)
        .expect("add v2");
    store
        .activate_secret_encryption_key(&key_id("v2"))
        .expect("activate v2");
    assert_eq!(
        store
            .get_secret(&first.key_id)
            .await
            .expect("decrypt-only v1"),
        Some(first.clone())
    );
    assert_eq!(
        store
            .get_secret(&second.key_id)
            .await
            .expect("decrypt-only v1"),
        Some(second.clone())
    );

    let outcome = store
        .rewrap_secret(&first.key_id)
        .await
        .expect("rewrap first");
    assert!(outcome.rewrapped);
    assert_eq!(outcome.previous_encryption_key_id, Some(key_id("v1")));
    assert_eq!(outcome.encryption_key_id, key_id("v2"));
    let raw_first = raw_material(&pool, &first.key_id).await;
    let store_with_v2 = SqlxWebhookStore::new(pool.clone())
        .with_secret_key_ring(WebhookSecretKeyRing::new(key_id("v2"), KEY_V2));
    assert_eq!(
        store_with_v2
            .get_secret(&first.key_id)
            .await
            .expect("rewrapped row reads with v2 only"),
        Some(first.clone())
    );
    assert!(
        store_with_v2.get_secret(&second.key_id).await.is_err(),
        "the second row still uses v1"
    );

    store
        .retire_secret_encryption_key(&key_id("v1"))
        .expect("retire v1");
    assert_eq!(
        store
            .get_secret(&first.key_id)
            .await
            .expect("rewrapped row survives v1 retirement"),
        Some(first.clone())
    );
    let error = store
        .get_secret(&second.key_id)
        .await
        .expect_err("unrewrapped row uses retired v1");
    assert!(error.to_string().contains("retired"));
    let report = store.rewrap_secrets().await.expect("rewrap report");
    assert_eq!(report.scanned, 2);
    assert_eq!(report.rewrapped, 0);
    assert_eq!(report.unchanged, 1);
    assert_eq!(report.failed, 1);
    assert_eq!(report.failures[0].secret_key_id, second.key_id);
    assert!(report.failures[0].error.to_string().contains("retired"));
    assert_eq!(raw_material(&pool, &first.key_id).await, raw_first);
    let metadata = store.secret_encryption_metadata().expect("metadata");
    assert_eq!(metadata.active_key_id, key_id("v2"));
    assert!(
        metadata
            .keys
            .iter()
            .any(|key| { key.key_id == key_id("v1") && key.state == EncryptionKeyState::Retired })
    );
}

#[tokio::test]
async fn sqlite_tampering_aad_changes_and_missing_keys_fail_safely() {
    let pool = pool().await;
    let store = SqlxWebhookStore::new(pool.clone())
        .with_secret_cipher(SecretCipher::new_with_key_id(key_id("v1"), KEY_V1));
    let first = secret("wh_sk_a", "first-tamper-secret", timestamp(0));
    let second = secret("wh_sk_b", "second-tamper-secret", timestamp(1));
    store
        .insert_secret(first.clone())
        .await
        .expect("insert first");
    store
        .insert_secret(second.clone())
        .await
        .expect("insert second");
    let raw_first = raw_material(&pool, &first.key_id).await;

    // Tamper with the ciphertext while keeping the envelope well formed.
    let mut parts = raw_first.split(':').map(str::to_owned).collect::<Vec<_>>();
    let mut ciphertext = URL_SAFE_NO_PAD
        .decode(parts[4].as_bytes())
        .expect("decode ciphertext");
    ciphertext[0] ^= 0x80;
    parts[4] = URL_SAFE_NO_PAD.encode(ciphertext);
    let tampered = parts.join(":");
    set_raw_material(&pool, &first.key_id, &tampered).await;
    let error = store
        .get_secret(&first.key_id)
        .await
        .expect_err("tampered ciphertext");
    assert!(error.to_string().contains("could not be decrypted"));
    assert!(!error.to_string().contains("first-tamper-secret"));
    assert!(!error.to_string().contains(&tampered));

    // Move the first ciphertext into the second signing-key row. The
    // authenticated signing-key id no longer matches, so AAD verification fails.
    set_raw_material(&pool, &second.key_id, &raw_first).await;
    let error = store
        .get_secret(&second.key_id)
        .await
        .expect_err("AAD mismatch");
    assert!(error.to_string().contains("could not be decrypted"));

    // A wrong key with the same identifier also fails authentication.
    let wrong_key_store = SqlxWebhookStore::new(pool.clone())
        .with_secret_cipher(SecretCipher::new_with_key_id(key_id("v1"), KEY_V2));
    let error = wrong_key_store
        .get_secret(&second.key_id)
        .await
        .expect_err("wrong key");
    assert!(error.to_string().contains("could not be decrypted"));

    // An unknown encryption key identifier is reported distinctly from tampering.
    let unknown_key_store = SqlxWebhookStore::new(pool.clone())
        .with_secret_cipher(SecretCipher::new_with_key_id(key_id("v9"), KEY_V2));
    let error = unknown_key_store
        .get_secret(&second.key_id)
        .await
        .expect_err("unknown key");
    assert!(error.to_string().contains("not available"));
}

#[tokio::test]
async fn sqlite_dispatcher_rewraps_and_signs_with_decrypted_material() {
    let upstream = MockUpstream::start().await.expect("upstream");
    upstream.queue(MockResponse::new(StatusCode::OK));
    let pool = pool().await;
    let store = SqlxWebhookStore::new(pool.clone())
        .with_secret_key_ring(WebhookSecretKeyRing::new(key_id("v1"), KEY_V1));
    let dispatcher = WebhookDispatcher::new(store.clone(), JobClient::memory(), test_config())
        .expect("dispatcher");
    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            format!("{}/hook", upstream.base_url()),
            ["invoice.paid"],
        ))
        .await
        .expect("create endpoint");
    let rotated = dispatcher
        .rotate_secret(&created.endpoint.id)
        .await
        .expect("rotate signing secret");
    assert!(
        raw_material(&pool, &rotated.key_id)
            .await
            .starts_with("keldstone-whsec:v1:")
    );

    store
        .add_secret_encryption_key(key_id("v2"), KEY_V2)
        .expect("add v2");
    store
        .activate_secret_encryption_key(&key_id("v2"))
        .expect("activate v2");
    let report = dispatcher
        .rewrap_secrets()
        .await
        .expect("rewrap through dispatcher");
    assert!(report.rewrapped >= 2, "{report:?}");
    assert_eq!(report.failed, 0);
    store
        .retire_secret_encryption_key(&key_id("v1"))
        .expect("retire v1");

    let deliveries = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_sqlite_encrypted"}),
        ))
        .await
        .expect("dispatch");
    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.expect("delivery attempt"));
    let request = &upstream.requests()[0];
    let timestamp = header(request, TIMESTAMP_HEADER).expect("timestamp header");
    let signature = header(request, SIGNATURE_HEADER).expect("signature header");
    assert!(verify_timestamped_signature(
        rotated.secret.as_bytes(),
        timestamp,
        &request.body,
        signature
    ));
    let delivery = dispatcher
        .delivery(&deliveries[0])
        .await
        .expect("delivery")
        .expect("delivery record");
    assert_eq!(delivery.status, DeliveryStatus::Succeeded);
    upstream.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn sqlite_reports_missing_row_and_unknown_encryption_key_safely() {
    let pool = pool().await;
    let store = SqlxWebhookStore::new(pool.clone())
        .with_secret_cipher(SecretCipher::new_with_key_id(key_id("v1"), KEY_V1));
    let missing = SecretKeyId::from("wh_sk_missing");
    let error = store
        .rewrap_secret(&missing)
        .await
        .expect_err("missing row");
    assert_eq!(error, WebhookError::NotFound);

    let stored = secret("wh_sk_row", "row-secret", timestamp(0));
    store.insert_secret(stored).await.expect("insert row");
    let unknown = SqlxWebhookStore::new(pool.clone())
        .with_secret_cipher(SecretCipher::new_with_key_id(key_id("v9"), KEY_V2));
    let report = unknown.rewrap_secrets().await.expect("rewrap report");
    assert_eq!(report.scanned, 1);
    assert_eq!(report.failed, 1);
    assert!(
        report.failures[0]
            .error
            .to_string()
            .contains("not available")
    );
    // The original store still decrypts its row.
    assert_eq!(
        store
            .get_secret(&SecretKeyId::from("wh_sk_row"))
            .await
            .expect("get")
            .expect("row")
            .secret,
        "row-secret"
    );
}
