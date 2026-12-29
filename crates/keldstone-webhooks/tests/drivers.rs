#![cfg(any(feature = "postgres", feature = "mysql"))]

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone_webhooks::{
    DeliveryFilter, DeliveryId, DeliveryRetentionPolicy, DeliveryStatus, EncryptionKeyId,
    EndpointFilter, EndpointId, SecretCipher, SecretKeyId, SecretRevocation, SecretRotation,
    SqlxWebhookStore, WebhookDelivery, WebhookEndpoint, WebhookSecret, WebhookSecretKeyRing,
    WebhookStore,
};

const TABLES: [&str; 3] = [
    "keldstone_webhook_deliveries",
    "keldstone_webhook_secrets",
    "keldstone_webhook_endpoints",
];

fn driver_delivery(
    id: &str,
    endpoint_id: EndpointId,
    status: DeliveryStatus,
    created_at: SystemTime,
) -> WebhookDelivery {
    WebhookDelivery {
        id: DeliveryId::from(id),
        endpoint_id,
        event_id: "evt_driver_retention".to_owned(),
        topic: "invoice.paid".to_owned(),
        payload: serde_json::json!({"invoice": "in_driver"}),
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

async fn assert_driver(store: impl WebhookStore) {
    let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let key = WebhookSecret {
        key_id: SecretKeyId::from("wh_sk_driver"),
        secret: "driver-secret-material".to_owned(),
        created_at: now,
        retired_at: None,
        revoked_at: None,
    };
    store
        .insert_secret(key.clone())
        .await
        .expect("insert secret");

    let endpoint = WebhookEndpoint {
        id: EndpointId::from("wh_ep_driver"),
        owner_id: "driver_owner".to_owned(),
        url: "https://example.com/hooks/driver".to_owned(),
        subscribed_topics: vec!["invoice.paid".to_owned()],
        active: true,
        secret_keys: vec![key.key_id.clone()],
        consecutive_failures: 0,
        disabled_at: None,
        disabled_reason: None,
        created_at: now,
        updated_at: now,
    };
    store
        .insert_endpoint(endpoint.clone())
        .await
        .expect("insert endpoint");
    assert_eq!(
        store
            .get_endpoint(&endpoint.id)
            .await
            .expect("get endpoint"),
        Some(endpoint.clone())
    );

    let failure = store
        .record_endpoint_failure(&endpoint.id, 2, "too many failures", now)
        .await
        .expect("record failure");
    assert_eq!(failure.endpoint.consecutive_failures, 1);
    assert!(!failure.auto_disabled);

    let new_secret = WebhookSecret {
        key_id: SecretKeyId::from("wh_sk_driver_new"),
        secret: "driver-new-secret-material".to_owned(),
        created_at: now,
        retired_at: None,
        revoked_at: None,
    };
    let rotated = store
        .rotate_endpoint_secret(SecretRotation {
            endpoint_id: endpoint.id.clone(),
            expected_current: Some(key.key_id.clone()),
            new_secret: new_secret.clone(),
            grace: Duration::from_secs(60),
            now,
        })
        .await
        .expect("rotate secret");
    assert_eq!(
        rotated.secret_keys,
        vec![new_secret.key_id.clone(), key.key_id.clone()]
    );
    let revoked = store
        .revoke_endpoint_secret(SecretRevocation {
            endpoint_id: endpoint.id.clone(),
            key_id: key.key_id.clone(),
            now,
        })
        .await
        .expect("revoke secret");
    assert_eq!(revoked.secret_keys, vec![new_secret.key_id.clone()]);

    store
        .record_endpoint_success(&endpoint.id, now + Duration::from_secs(1))
        .await
        .expect("record success");
    assert_eq!(
        store
            .list_endpoints(EndpointFilter::owner("driver_owner").topic("invoice.paid"))
            .await
            .expect("list endpoints")
            .len(),
        1
    );

    let delivery = WebhookDelivery {
        id: DeliveryId::from("wh_dlv_driver"),
        endpoint_id: endpoint.id.clone(),
        event_id: "evt_driver".to_owned(),
        topic: "invoice.paid".to_owned(),
        payload: serde_json::json!({"invoice": "in_driver"}),
        status: DeliveryStatus::Queued,
        attempts: 0,
        last_status_code: None,
        last_error: None,
        job_id: None,
        created_at: now,
        updated_at: now,
        completed_at: None,
    };
    store
        .insert_delivery(delivery.clone())
        .await
        .expect("insert delivery");
    let mut updated = delivery;
    updated.status = DeliveryStatus::Succeeded;
    updated.attempts = 1;
    updated.last_status_code = Some(200);
    updated.updated_at = now + Duration::from_secs(1);
    updated.completed_at = Some(now + Duration::from_secs(1));
    store
        .update_delivery(updated.clone())
        .await
        .expect("update delivery");
    assert_eq!(
        store.get_delivery(&updated.id).await.expect("get delivery"),
        Some(updated.clone())
    );
    assert_eq!(
        store
            .list_deliveries(
                DeliveryFilter::default()
                    .endpoint(endpoint.id.clone())
                    .status(DeliveryStatus::Succeeded)
            )
            .await
            .expect("list deliveries"),
        vec![updated]
    );

    store
        .insert_delivery(driver_delivery(
            "wh_dlv_driver_extra",
            endpoint.id.clone(),
            DeliveryStatus::Succeeded,
            now + Duration::from_secs(2),
        ))
        .await
        .expect("insert extra delivery");
    store
        .insert_delivery(driver_delivery(
            "wh_dlv_driver_queued",
            endpoint.id.clone(),
            DeliveryStatus::Queued,
            now + Duration::from_secs(2),
        ))
        .await
        .expect("insert queued delivery");
    let report = store
        .purge_deliveries(DeliveryRetentionPolicy::new().older_than(now + Duration::from_secs(3)))
        .await
        .expect("age retention");
    assert_eq!(report.removed_by_age, 2);
    assert_eq!(report.remaining_terminal, 0);
    assert_eq!(report.retained_in_flight, 1);
    assert!(
        store
            .get_delivery(&DeliveryId::from("wh_dlv_driver_queued"))
            .await
            .expect("get queued delivery")
            .is_some()
    );

    for (id, offset) in [
        ("wh_dlv_driver_count_1", 4),
        ("wh_dlv_driver_count_2", 5),
        ("wh_dlv_driver_count_3", 6),
    ] {
        store
            .insert_delivery(driver_delivery(
                id,
                endpoint.id.clone(),
                DeliveryStatus::Succeeded,
                now + Duration::from_secs(offset),
            ))
            .await
            .expect("insert count delivery");
    }
    let report = store
        .purge_deliveries(DeliveryRetentionPolicy::new().keep_newest_per_endpoint(1))
        .await
        .expect("count retention");
    assert_eq!(report.removed_by_count, 2);
    assert_eq!(report.remaining_terminal, 1);
    assert_eq!(report.retained_in_flight, 1);
    assert!(
        store
            .get_delivery(&DeliveryId::from("wh_dlv_driver_count_3"))
            .await
            .expect("get newest delivery")
            .is_some()
    );
    assert!(
        store
            .get_delivery(&DeliveryId::from("wh_dlv_driver_count_1"))
            .await
            .expect("get oldest delivery")
            .is_none()
    );
}

async fn assert_encrypted_driver<DB>(store: &SqlxWebhookStore<DB>)
where
    DB: sqlx::Database + Send + Sync + 'static,
    SqlxWebhookStore<DB>: WebhookStore,
{
    let now = UNIX_EPOCH + Duration::from_secs(1_700_000_001);
    let v1 = EncryptionKeyId::new("driver_v1").expect("key id");
    let v2 = EncryptionKeyId::new("driver_v2").expect("key id");
    let secret = WebhookSecret {
        key_id: SecretKeyId::from("wh_sk_driver_encrypted"),
        secret: "driver-encrypted-secret-material".to_owned(),
        created_at: now,
        retired_at: None,
        revoked_at: None,
    };
    let first = SqlxWebhookStore::new(store.pool().clone())
        .with_secret_cipher(SecretCipher::new_with_key_id(v1.clone(), [31; 32]));
    first
        .insert_secret(secret.clone())
        .await
        .expect("insert encrypted secret");
    assert_eq!(
        first
            .get_secret(&secret.key_id)
            .await
            .expect("get encrypted secret"),
        Some(secret.clone())
    );

    let mut ring = WebhookSecretKeyRing::new(v2.clone(), [32; 32]);
    ring.add_key(v1.clone(), [31; 32]).expect("add v1");
    ring.activate_key(&v2).expect("activate v2");
    let second = SqlxWebhookStore::new(store.pool().clone()).with_secret_key_ring(ring);
    assert_eq!(
        second
            .get_secret(&secret.key_id)
            .await
            .expect("get with decrypt-only v1"),
        Some(secret.clone())
    );
    let outcome = second
        .rewrap_secret(&secret.key_id)
        .await
        .expect("rewrap secret");
    assert!(outcome.rewrapped);
    assert_eq!(outcome.previous_encryption_key_id, Some(v1));
    assert_eq!(outcome.encryption_key_id, v2.clone());

    let third = SqlxWebhookStore::new(store.pool().clone())
        .with_secret_cipher(SecretCipher::new_with_key_id(v2, [32; 32]));
    assert_eq!(
        third
            .get_secret(&secret.key_id)
            .await
            .expect("get with v2 only"),
        Some(secret.clone())
    );
    third
        .delete_secret(&secret.key_id)
        .await
        .expect("delete encrypted secret");
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_store_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("postgres pool");
    for table in TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&pool)
            .await
            .expect("drop webhook table");
    }
    keldstone_webhooks::setup_postgres(&pool)
        .await
        .expect("setup postgres schema");
    let store = SqlxWebhookStore::new(pool);
    assert_driver(store.clone()).await;
    assert_encrypted_driver(&store).await;
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_store_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_MYSQL_URL") else {
        return;
    };
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("mysql pool");
    for table in TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&pool)
            .await
            .expect("drop webhook table");
    }
    keldstone_webhooks::setup_mysql(&pool)
        .await
        .expect("setup mysql schema");
    let store = SqlxWebhookStore::new(pool);
    assert_driver(store.clone()).await;
    assert_encrypted_driver(&store).await;
}
