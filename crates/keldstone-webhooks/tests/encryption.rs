mod common;

use std::time::{Duration, SystemTime};

use common::{MockResponse, MockUpstream};
use http::StatusCode;
use keldstone_http_client::UrlPolicy;
use keldstone_jobs::JobClient;
use keldstone_webhook::verify_timestamped_signature;
use keldstone_webhooks::{
    EncryptionKeyId, EncryptionKeyState, MemoryWebhookStore, NewWebhookEndpoint, SIGNATURE_HEADER,
    SecretCipher, SecretKeyId, SecretRewrapOutcome, TIMESTAMP_HEADER, WebhookConfig,
    WebhookDispatcher, WebhookError, WebhookEvent, WebhookSecret, WebhookSecretKeyRing,
    WebhookStore,
};
use serde_json::json;

const KEY_V1: [u8; 32] = [1; 32];
const KEY_V2: [u8; 32] = [2; 32];

fn key_id(value: &str) -> EncryptionKeyId {
    EncryptionKeyId::new(value).expect("valid encryption key id")
}

fn secret(key_id: &str, secret: &str) -> WebhookSecret {
    WebhookSecret {
        key_id: SecretKeyId::from(key_id),
        secret: secret.to_owned(),
        created_at: SystemTime::UNIX_EPOCH,
        retired_at: None,
        revoked_at: None,
    }
}

fn test_config() -> WebhookConfig {
    WebhookConfig::default()
        .url_policy(UrlPolicy::public_only().allow_host("127.0.0.1"))
        .retry_backoff(Duration::from_millis(1))
}

#[tokio::test]
async fn legacy_raw_round_trip_without_cipher_is_unchanged() {
    let store = MemoryWebhookStore::new();
    let mut stored = secret("wh_sk_legacy", "legacy-raw-signing-secret");
    store.insert_secret(stored.clone()).await.expect("insert");
    assert_eq!(
        store.get_secret(&stored.key_id).await.expect("get secret"),
        Some(stored.clone())
    );
    assert!(!format!("{stored:?}").contains(&stored.secret));
    stored.retired_at = Some(SystemTime::UNIX_EPOCH);
    stored.revoked_at = Some(SystemTime::UNIX_EPOCH);
    store.update_secret(stored.clone()).await.expect("update");
    assert_eq!(
        store.get_secret(&stored.key_id).await.expect("get updated"),
        Some(stored)
    );
    assert!(store.secret_encryption_metadata().is_none());
    assert!(!store.secret_legacy_plaintext_enabled());
    let error = store
        .rewrap_secrets()
        .await
        .expect_err("no cipher configured");
    assert!(matches!(error, WebhookError::Invalid(_)));
    assert!(!error.to_string().contains("legacy-raw-signing-secret"));
}

#[tokio::test]
async fn memory_store_encrypts_and_rotates_encryption_keys() {
    let v1 = key_id("v1");
    let v2 = key_id("v2");
    let store = MemoryWebhookStore::new()
        .with_secret_key_ring(WebhookSecretKeyRing::new(v1.clone(), KEY_V1));
    let original = secret("wh_sk_encrypted", "signing-secret-material");

    store.insert_secret(original.clone()).await.expect("insert");
    assert_eq!(
        store
            .get_secret(&original.key_id)
            .await
            .expect("get secret"),
        Some(original.clone()),
        "the public API must keep returning plaintext"
    );
    let metadata = store.secret_encryption_metadata().expect("metadata");
    assert_eq!(metadata.active_key_id, v1);
    assert!(!metadata.legacy_plaintext_enabled);
    assert_eq!(
        metadata.keys,
        vec![keldstone_webhooks::EncryptionKeyMetadata {
            key_id: v1.clone(),
            state: EncryptionKeyState::Active,
        }]
    );
    let debug = format!("{metadata:?}");
    assert!(!debug.contains("signing-secret-material"));

    store
        .add_secret_encryption_key(v2.clone(), KEY_V2)
        .expect("add v2");
    store
        .activate_secret_encryption_key(&v2)
        .expect("activate v2");
    assert_eq!(
        store
            .get_secret(&original.key_id)
            .await
            .expect("get with decrypt-only v1"),
        Some(original.clone())
    );

    let outcome = store.rewrap_secret(&original.key_id).await.expect("rewrap");
    assert!(outcome.rewrapped);
    assert_eq!(outcome.secret_key_id, original.key_id);
    assert_eq!(outcome.previous_encryption_key_id, Some(v1.clone()));
    assert_eq!(outcome.encryption_key_id, v2);
    assert_eq!(
        store
            .get_secret(&original.key_id)
            .await
            .expect("get rewrapped"),
        Some(original.clone())
    );
    let again = store
        .rewrap_secret(&original.key_id)
        .await
        .expect("no-op rewrap");
    assert!(!again.rewrapped);
    assert_eq!(again.previous_encryption_key_id, Some(v2.clone()));

    store.retire_secret_encryption_key(&v1).expect("retire v1");
    assert_eq!(
        store
            .get_secret(&original.key_id)
            .await
            .expect("rewrapped row survives retirement"),
        Some(original)
    );
    let metadata = store.secret_encryption_metadata().expect("metadata");
    assert!(
        metadata
            .keys
            .iter()
            .any(|key| { key.key_id == v1 && key.state == EncryptionKeyState::Retired })
    );
    assert!(
        metadata
            .keys
            .iter()
            .any(|key| { key.key_id == v2 && key.state == EncryptionKeyState::Active })
    );
}

#[tokio::test]
async fn memory_store_fails_safely_for_missing_retired_and_wrong_keys() {
    let v1 = key_id("v1");
    let v2 = key_id("v2");
    let store = MemoryWebhookStore::new()
        .with_secret_cipher(SecretCipher::new_with_key_id(v1.clone(), KEY_V1));
    let original = secret("wh_sk_key_failures", "key-failure-secret");
    store.insert_secret(original.clone()).await.expect("insert");

    // The row's v1 key is unknown to this ring.
    store.configure_secret_key_ring(WebhookSecretKeyRing::new(v2.clone(), KEY_V2));
    let error = store
        .get_secret(&original.key_id)
        .await
        .expect_err("unknown key");
    let message = error.to_string();
    assert!(message.contains("not available"), "{message}");
    assert!(!message.contains(&original.secret));
    let report = store.rewrap_secrets().await.expect("rewrap report");
    assert_eq!(report.scanned, 1);
    assert_eq!(report.failed, 1);
    assert_eq!(report.rewrapped, 0);
    assert_eq!(report.unchanged, 0);
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].secret_key_id, original.key_id);
    assert!(
        !report.failures[0]
            .error
            .to_string()
            .contains(&original.secret)
    );

    // Add v1 as decrypt-only and activate v2, then retire v1 before rewrapping.
    let mut ring = WebhookSecretKeyRing::new(v2.clone(), KEY_V2);
    ring.add_key(v1.clone(), KEY_V1).expect("add v1");
    store.configure_secret_key_ring(ring.clone());
    assert_eq!(
        store
            .get_secret(&original.key_id)
            .await
            .expect("v1 decrypt-only"),
        Some(original.clone())
    );
    ring.retire_key(&v1).expect("retire v1");
    store.configure_secret_key_ring(ring);
    let error = store
        .get_secret(&original.key_id)
        .await
        .expect_err("retired key");
    let message = error.to_string();
    assert!(message.contains("retired"), "{message}");
    // Reuse the v1 identifier with a different key for the wrong-key case.
    store.configure_secret_key_ring(WebhookSecretKeyRing::new(v1.clone(), KEY_V2));
    let error = store
        .get_secret(&original.key_id)
        .await
        .expect_err("wrong key");
    let message = error.to_string();
    assert!(message.contains("could not be decrypted"), "{message}");
}

#[tokio::test]
async fn legacy_plaintext_requires_explicit_mode_and_rewraps_while_new_writes_encrypt() {
    let v1 = key_id("v1");
    let store = MemoryWebhookStore::new();
    let legacy = secret("wh_sk_plaintext", "plaintext-signing-secret");
    store
        .insert_secret(legacy.clone())
        .await
        .expect("insert legacy");

    store.configure_secret_key_ring(WebhookSecretKeyRing::new(v1.clone(), KEY_V1));
    let error = store
        .get_secret(&legacy.key_id)
        .await
        .expect_err("legacy plaintext is disabled by default");
    assert!(matches!(error, WebhookError::Store(_)));
    assert!(error.to_string().contains("not encrypted"));
    assert!(!error.to_string().contains(&legacy.secret));

    store
        .set_secret_legacy_plaintext(true)
        .expect("enable legacy");
    assert!(store.secret_legacy_plaintext_enabled());
    assert_eq!(
        store.get_secret(&legacy.key_id).await.expect("legacy read"),
        Some(legacy.clone())
    );

    // New writes are encrypted even while legacy plaintext reading is enabled.
    let new_secret = secret("wh_sk_new_write", "new-signing-secret");
    store
        .insert_secret(new_secret.clone())
        .await
        .expect("insert new");
    let no_op = store
        .rewrap_secret(&new_secret.key_id)
        .await
        .expect("new write is already encrypted");
    assert!(!no_op.rewrapped);
    assert_eq!(no_op.previous_encryption_key_id, Some(v1.clone()));

    let report = store.rewrap_secrets().await.expect("rewrap all");
    assert_eq!(report.scanned, 2);
    assert_eq!(report.rewrapped, 1);
    assert_eq!(report.unchanged, 1);
    assert_eq!(report.failed, 0);
    assert!(report.failures.is_empty());

    store
        .set_secret_legacy_plaintext(false)
        .expect("disable legacy");
    assert_eq!(
        store
            .get_secret(&legacy.key_id)
            .await
            .expect("rewrapped legacy row"),
        Some(legacy)
    );
    assert_eq!(
        store.get_secret(&new_secret.key_id).await.expect("new row"),
        Some(new_secret)
    );
    let no_op = store.rewrap_secrets().await.expect("idempotent rewrap");
    assert_eq!(no_op.rewrapped, 0);
    assert_eq!(no_op.unchanged, 2);
}

#[tokio::test]
async fn dispatcher_rewraps_and_signs_with_decrypted_rotated_material() {
    let upstream = MockUpstream::start().await.expect("upstream");
    upstream.queue(MockResponse::new(StatusCode::OK));
    // Clone the store so the application can rotate encryption keys while the
    // dispatcher keeps using it.
    let store = MemoryWebhookStore::new().with_secret_cipher(SecretCipher::new([7; 32]));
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

    assert!(dispatcher.secret_encryption_metadata().is_some());
    let outcome = dispatcher
        .rewrap_secret(&created.secret.key_id)
        .await
        .expect("rewrap through dispatcher");
    assert!(matches!(
        outcome,
        SecretRewrapOutcome {
            rewrapped: false,
            ..
        }
    ));
    assert_eq!(
        store
            .get_secret(&rotated.key_id)
            .await
            .expect("decrypted store read")
            .expect("stored rotated secret")
            .secret,
        rotated.secret
    );

    let deliveries = dispatcher
        .dispatch(WebhookEvent::new(
            "owner_1",
            "invoice.paid",
            json!({"invoice": "in_encrypted_store"}),
        ))
        .await
        .expect("dispatch");
    let worker = dispatcher.worker(());
    assert!(worker.run_once().await.expect("delivery attempt"));

    let requests = upstream.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    let timestamp = request
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(TIMESTAMP_HEADER))
        .map(|(_, value)| value.as_str())
        .expect("timestamp header");
    let signature = request
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(SIGNATURE_HEADER))
        .map(|(_, value)| value.as_str())
        .expect("signature header");
    assert!(verify_timestamped_signature(
        rotated.secret.as_bytes(),
        timestamp,
        &request.body,
        signature
    ));
    assert!(!verify_timestamped_signature(
        created.secret.secret.as_bytes(),
        timestamp,
        &request.body,
        signature
    ));
    let delivery = dispatcher
        .delivery(&deliveries[0])
        .await
        .expect("delivery")
        .expect("delivery record");
    assert_eq!(
        delivery.status,
        keldstone_webhooks::DeliveryStatus::Succeeded
    );
    upstream.shutdown().await.expect("shutdown");
}

#[test]
fn cipher_and_ring_debug_output_redacts_material() {
    let cipher = SecretCipher::new([0xab; 32]);
    let debug = format!("{cipher:?}");
    assert!(debug.contains("SecretCipher"));
    assert!(debug.contains("[redacted]"));
    assert!(!debug.contains("ab"));
    assert!(!debug.contains("171"));

    let mut ring = WebhookSecretKeyRing::new(key_id("v1"), [0xcd; 32]).with_legacy_plaintext();
    ring.add_key(key_id("v2"), [0xef; 32]).expect("add key");
    ring.activate_key(&key_id("v2")).expect("activate");
    let debug = format!("{ring:?}");
    assert!(debug.contains("v1"));
    assert!(debug.contains("v2"));
    assert!(!debug.contains("cd"));
    assert!(!debug.contains("ef"));
    assert!(!debug.contains("205"));
    assert!(!debug.contains("239"));
    let metadata = ring.metadata();
    assert!(metadata.legacy_plaintext_enabled);
    assert!(!format!("{metadata:?}").contains("signing-secret"));
}

#[test]
fn sensitive_error_messages_do_not_echo_material() {
    let secret_key_id = SecretKeyId::from("wh_sk_error");
    let ring = WebhookSecretKeyRing::new(key_id("v1"), KEY_V1);
    let encrypted = ring
        .encrypt(&secret_key_id, "do-not-echo-this-secret")
        .expect("encrypt");
    let wrong = WebhookSecretKeyRing::new(key_id("v1"), KEY_V2);
    let error = wrong
        .decrypt(&secret_key_id, &encrypted)
        .expect_err("wrong key");
    let message = error.to_string();
    assert!(!message.contains("do-not-echo-this-secret"));
    assert!(!message.contains(encrypted.as_str()));
    assert!(!message.contains("v1"));
    assert!(!message.contains("wh_sk_error"));
}
