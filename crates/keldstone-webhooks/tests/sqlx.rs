#![cfg(feature = "sqlite")]

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone_jobs::{JobClient, JobId, JobStatus};
use keldstone_webhooks::{
    DeliveryFilter, DeliveryId, DeliveryRetentionPolicy, DeliveryStatus, EndpointFilter,
    EndpointId, SecretKeyId, SecretRevocation, SecretRotation, SqlxWebhookStore, WebhookConfig,
    WebhookDelivery, WebhookDispatcher, WebhookEndpoint, WebhookError, WebhookSecret, WebhookStore,
    setup_retention_indexes_sqlite, setup_sqlite,
};
use sqlx::sqlite::SqlitePoolOptions;

const BASE_NANOS: u64 = 1_700_000_000_123_456_789;

fn timestamp(offset_nanos: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_nanos(BASE_NANOS + offset_nanos)
}

async fn sqlite_store() -> SqlxWebhookStore<sqlx::Sqlite> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    setup_sqlite(&pool).await.expect("webhook schema");
    setup_retention_indexes_sqlite(&pool)
        .await
        .expect("webhook retention index");
    setup_retention_indexes_sqlite(&pool)
        .await
        .expect("idempotent webhook retention index");
    SqlxWebhookStore::new(pool)
}

fn secret(key: &str, created_at: SystemTime) -> WebhookSecret {
    WebhookSecret {
        key_id: SecretKeyId::from(key),
        secret: format!("raw-secret-{key}"),
        created_at,
        retired_at: None,
        revoked_at: None,
    }
}

fn endpoint(
    owner: &str,
    topics: &[&str],
    secret_keys: Vec<SecretKeyId>,
    created_at: SystemTime,
) -> WebhookEndpoint {
    WebhookEndpoint {
        id: EndpointId::generate(),
        owner_id: owner.to_owned(),
        url: format!("https://example.com/hooks/{owner}"),
        subscribed_topics: topics.iter().map(|topic| (*topic).to_owned()).collect(),
        active: true,
        secret_keys,
        consecutive_failures: 0,
        disabled_at: None,
        disabled_reason: None,
        created_at,
        updated_at: created_at,
    }
}

fn delivery(
    endpoint_id: EndpointId,
    status: DeliveryStatus,
    created_at: SystemTime,
) -> WebhookDelivery {
    WebhookDelivery {
        id: DeliveryId::generate(),
        endpoint_id,
        event_id: "evt_1".to_owned(),
        topic: "invoice.paid".to_owned(),
        payload: serde_json::json!({"invoice": "in_secret_payload"}),
        status,
        attempts: 0,
        last_status_code: None,
        last_error: None,
        job_id: None,
        created_at,
        updated_at: created_at,
        completed_at: None,
    }
}

#[tokio::test]
async fn sqlite_round_trips_endpoints_secrets_and_deliveries() {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    setup_sqlite(&pool).await.expect("first setup");
    setup_sqlite(&pool).await.expect("idempotent setup");
    let store = SqlxWebhookStore::new(pool);

    let created = timestamp(0);
    let key = secret("wh_sk_one", created);
    store
        .insert_secret(key.clone())
        .await
        .expect("insert secret");

    let mut first = endpoint(
        "owner_1",
        &["invoice.paid"],
        vec![key.key_id.clone()],
        created,
    );
    let second = endpoint(
        "owner_1",
        &["*"],
        vec![key.key_id.clone()],
        timestamp(1_000),
    );
    let third = endpoint("owner_2", &["user.created"], Vec::new(), timestamp(2_000));
    store
        .insert_endpoint(first.clone())
        .await
        .expect("insert endpoint");
    store.insert_endpoint(second.clone()).await.expect("insert");
    store.insert_endpoint(third.clone()).await.expect("insert");

    assert_eq!(
        store.get_endpoint(&first.id).await.expect("get endpoint"),
        Some(first.clone())
    );
    assert_eq!(
        store
            .get_endpoint(&EndpointId::from("wh_ep_missing"))
            .await
            .expect("get missing"),
        None
    );
    let duplicate = store
        .insert_endpoint(first.clone())
        .await
        .expect_err("duplicate endpoint");
    assert!(matches!(duplicate, WebhookError::Conflict(_)));

    assert_eq!(
        store
            .list_endpoints(EndpointFilter::owner("owner_1"))
            .await
            .expect("list owner"),
        vec![first.clone(), second.clone()]
    );
    assert_eq!(
        store
            .list_endpoints(EndpointFilter::owner("owner_1").active())
            .await
            .expect("list active"),
        vec![first.clone(), second.clone()]
    );
    assert_eq!(
        store
            .list_endpoints(EndpointFilter::owner("owner_1").topic("invoice.paid"))
            .await
            .expect("list topic"),
        vec![first.clone(), second.clone()]
    );
    assert_eq!(
        store
            .list_endpoints(EndpointFilter::owner("owner_1").topic("anything"))
            .await
            .expect("list wildcard"),
        vec![second.clone()]
    );
    assert_eq!(
        store
            .list_endpoints(EndpointFilter::owner("owner_1").limit(1))
            .await
            .expect("list limited"),
        vec![first.clone()]
    );
    assert!(
        store
            .list_endpoints(EndpointFilter::owner("owner_2").topic("no.match"))
            .await
            .expect("list no match")
            .is_empty()
    );

    first.url = "https://example.com/hooks/updated".to_owned();
    first.subscribed_topics = vec!["invoice.paid".to_owned(), "invoice.failed".to_owned()];
    first.active = false;
    first.consecutive_failures = 7;
    first.disabled_at = Some(timestamp(3_000));
    first.disabled_reason = Some("operator disabled".to_owned());
    first.updated_at = timestamp(3_000);
    store
        .update_endpoint(first.clone())
        .await
        .expect("update endpoint");
    assert_eq!(
        store.get_endpoint(&first.id).await.expect("get updated"),
        Some(first.clone())
    );
    assert!(
        store
            .list_endpoints(EndpointFilter::owner("owner_1").active())
            .await
            .expect("active after disable")
            .iter()
            .all(|endpoint| endpoint.id != first.id)
    );
    let missing = endpoint("owner_1", &["*"], Vec::new(), created);
    assert_eq!(
        store
            .update_endpoint(missing)
            .await
            .expect_err("update missing endpoint"),
        WebhookError::NotFound
    );

    store
        .delete_endpoint(&second.id)
        .await
        .expect("delete endpoint");
    assert_eq!(
        store.get_endpoint(&second.id).await.expect("get deleted"),
        None
    );
    store
        .delete_endpoint(&EndpointId::from("wh_ep_missing"))
        .await
        .expect("delete missing endpoint");

    let stored_key = store
        .get_secret(&key.key_id)
        .await
        .expect("get secret")
        .expect("stored secret");
    assert_eq!(stored_key, key);
    assert!(!format!("{stored_key:?}").contains(&key.secret));
    let duplicate_secret = store
        .insert_secret(key.clone())
        .await
        .expect_err("duplicate secret");
    assert!(matches!(duplicate_secret, WebhookError::Conflict(_)));
    assert!(!duplicate_secret.to_string().contains(&key.secret));

    let missing_secret = secret("wh_sk_missing", created);
    assert_eq!(
        store
            .update_secret(missing_secret)
            .await
            .expect_err("update missing secret"),
        WebhookError::NotFound
    );

    let mut updated_key = key.clone();
    updated_key.retired_at = Some(timestamp(4_000));
    updated_key.revoked_at = Some(timestamp(5_000));
    store
        .update_secret(updated_key.clone())
        .await
        .expect("update secret");
    assert_eq!(
        store.get_secret(&key.key_id).await.expect("get secret"),
        Some(updated_key)
    );
    store
        .delete_secret(&key.key_id)
        .await
        .expect("delete secret");
    assert_eq!(
        store.get_secret(&key.key_id).await.expect("get secret"),
        None
    );
    store
        .delete_secret(&SecretKeyId::from("wh_sk_missing"))
        .await
        .expect("delete missing secret");

    let created_delivery = delivery(first.id.clone(), DeliveryStatus::Queued, timestamp(10_000));
    let newer_delivery = delivery(
        first.id.clone(),
        DeliveryStatus::Succeeded,
        timestamp(20_000),
    );
    store
        .insert_delivery(created_delivery.clone())
        .await
        .expect("insert delivery");
    store
        .insert_delivery(newer_delivery.clone())
        .await
        .expect("insert newer delivery");
    assert_eq!(
        store
            .get_delivery(&created_delivery.id)
            .await
            .expect("get delivery"),
        Some(created_delivery.clone())
    );
    let duplicate_delivery = store
        .insert_delivery(created_delivery.clone())
        .await
        .expect_err("duplicate delivery");
    assert!(matches!(duplicate_delivery, WebhookError::Conflict(_)));
    assert!(!duplicate_delivery.to_string().contains("in_secret_payload"));

    assert_eq!(
        store
            .list_deliveries(DeliveryFilter::default().endpoint(first.id.clone()))
            .await
            .expect("list deliveries"),
        vec![newer_delivery.clone(), created_delivery.clone()]
    );
    assert_eq!(
        store
            .list_deliveries(
                DeliveryFilter::default()
                    .endpoint(first.id.clone())
                    .status(DeliveryStatus::Queued)
            )
            .await
            .expect("list queued"),
        vec![created_delivery.clone()]
    );
    assert_eq!(
        store
            .list_deliveries(DeliveryFilter::default().limit(1))
            .await
            .expect("list limited deliveries"),
        vec![newer_delivery]
    );

    let mut updated_delivery = created_delivery.clone();
    updated_delivery.status = DeliveryStatus::Succeeded;
    updated_delivery.attempts = 1;
    updated_delivery.last_status_code = Some(200);
    updated_delivery.job_id = Some(JobId::from("job_1".to_owned()));
    updated_delivery.updated_at = timestamp(30_000);
    updated_delivery.completed_at = Some(timestamp(30_000));
    store
        .update_delivery(updated_delivery.clone())
        .await
        .expect("update delivery");
    let fetched_delivery = store
        .get_delivery(&updated_delivery.id)
        .await
        .expect("get updated delivery")
        .expect("updated delivery");
    assert_eq!(fetched_delivery, updated_delivery);
    assert!(!format!("{fetched_delivery:?}").contains("in_secret_payload"));

    let missing_delivery = delivery(first.id.clone(), DeliveryStatus::Queued, timestamp(40_000));
    assert_eq!(
        store
            .update_delivery(missing_delivery)
            .await
            .expect_err("update missing delivery"),
        WebhookError::NotFound
    );
    assert_eq!(
        store
            .get_delivery(&DeliveryId::from("wh_dlv_missing"))
            .await
            .expect("get missing delivery"),
        None
    );
}

#[tokio::test]
async fn sqlite_secret_rotation_and_revocation_are_atomic() {
    let store = sqlite_store().await;
    let created = timestamp(0);
    let old = secret("wh_sk_old", created);
    let endpoint = endpoint(
        "owner_1",
        &["invoice.paid"],
        vec![old.key_id.clone()],
        created,
    );
    store
        .insert_secret(old.clone())
        .await
        .expect("insert secret");
    store
        .insert_endpoint(endpoint.clone())
        .await
        .expect("insert endpoint");
    let endpoint_id = endpoint.id.clone();

    let now = timestamp(10_000);
    let new = secret("wh_sk_new", now);
    let rotated = store
        .rotate_endpoint_secret(SecretRotation {
            endpoint_id: endpoint_id.clone(),
            expected_current: Some(old.key_id.clone()),
            new_secret: new.clone(),
            grace: Duration::from_secs(60),
            now,
        })
        .await
        .expect("rotate");
    assert_eq!(
        rotated.secret_keys,
        vec![new.key_id.clone(), old.key_id.clone()]
    );
    assert_eq!(rotated.updated_at, now);
    assert_eq!(
        store
            .get_secret(&old.key_id)
            .await
            .expect("old secret")
            .expect("old secret row")
            .retired_at,
        Some(now + Duration::from_secs(60))
    );
    assert_eq!(
        store.get_secret(&new.key_id).await.expect("new secret"),
        Some(new.clone())
    );

    let stale = secret("wh_sk_stale", now);
    let stale_error = store
        .rotate_endpoint_secret(SecretRotation {
            endpoint_id: endpoint_id.clone(),
            expected_current: Some(old.key_id.clone()),
            new_secret: stale.clone(),
            grace: Duration::from_secs(60),
            now,
        })
        .await
        .expect_err("stale rotation");
    assert!(matches!(stale_error, WebhookError::Conflict(_)));
    assert_eq!(
        store.get_secret(&stale.key_id).await.expect("stale secret"),
        None
    );
    let unchanged = store
        .get_endpoint(&endpoint_id)
        .await
        .expect("get endpoint")
        .expect("endpoint");
    assert_eq!(
        unchanged.secret_keys,
        vec![new.key_id.clone(), old.key_id.clone()]
    );
    assert_eq!(unchanged.updated_at, now);

    let mut duplicate = secret("wh_sk_new", now);
    duplicate.secret = "different-material".to_owned();
    let duplicate_error = store
        .rotate_endpoint_secret(SecretRotation {
            endpoint_id: endpoint_id.clone(),
            expected_current: Some(new.key_id.clone()),
            new_secret: duplicate,
            grace: Duration::ZERO,
            now: timestamp(20_000),
        })
        .await
        .expect_err("duplicate key rotation");
    assert!(matches!(duplicate_error, WebhookError::Conflict(_)));
    assert_eq!(
        store.get_secret(&new.key_id).await.expect("new secret"),
        Some(new.clone())
    );
    assert_eq!(
        store
            .get_endpoint(&endpoint_id)
            .await
            .expect("get endpoint")
            .expect("endpoint")
            .secret_keys,
        vec![new.key_id.clone(), old.key_id.clone()]
    );

    let unknown = secret("wh_sk_unknown", now);
    assert_eq!(
        store
            .rotate_endpoint_secret(SecretRotation {
                endpoint_id: EndpointId::from("wh_ep_missing"),
                expected_current: None,
                new_secret: unknown.clone(),
                grace: Duration::ZERO,
                now,
            })
            .await
            .expect_err("rotate missing endpoint"),
        WebhookError::NotFound
    );
    assert_eq!(
        store.get_secret(&unknown.key_id).await.expect("unknown"),
        None
    );

    let now2 = timestamp(20_000);
    let newer = secret("wh_sk_newer", now2);
    let rotated_without_grace = store
        .rotate_endpoint_secret(SecretRotation {
            endpoint_id: endpoint_id.clone(),
            expected_current: Some(new.key_id.clone()),
            new_secret: newer.clone(),
            grace: Duration::ZERO,
            now: now2,
        })
        .await
        .expect("rotate without grace");
    assert_eq!(
        rotated_without_grace.secret_keys,
        vec![newer.key_id.clone()]
    );
    assert_eq!(
        store
            .get_secret(&new.key_id)
            .await
            .expect("demoted secret")
            .expect("demoted secret row")
            .revoked_at,
        Some(now2)
    );
    assert_eq!(
        store
            .get_secret(&old.key_id)
            .await
            .expect("older secret")
            .expect("older secret row")
            .revoked_at,
        Some(now2)
    );

    let now3 = timestamp(30_000);
    let newest = secret("wh_sk_newest", now3);
    let rotated_again = store
        .rotate_endpoint_secret(SecretRotation {
            endpoint_id: endpoint_id.clone(),
            expected_current: Some(newer.key_id.clone()),
            new_secret: newest.clone(),
            grace: Duration::from_secs(3_600),
            now: now3,
        })
        .await
        .expect("rotate again");
    assert_eq!(
        rotated_again.secret_keys,
        vec![newest.key_id.clone(), newer.key_id.clone()]
    );

    let revoke_current = store
        .revoke_endpoint_secret(SecretRevocation {
            endpoint_id: endpoint_id.clone(),
            key_id: newest.key_id.clone(),
            now: timestamp(35_000),
        })
        .await
        .expect_err("revoke current");
    assert!(matches!(revoke_current, WebhookError::Invalid(_)));
    assert_eq!(
        store
            .get_endpoint(&endpoint_id)
            .await
            .expect("endpoint")
            .expect("endpoint row")
            .secret_keys,
        vec![newest.key_id.clone(), newer.key_id.clone()]
    );

    let now4 = timestamp(40_000);
    let revoked = store
        .revoke_endpoint_secret(SecretRevocation {
            endpoint_id: endpoint_id.clone(),
            key_id: newer.key_id.clone(),
            now: now4,
        })
        .await
        .expect("revoke previous");
    assert_eq!(revoked.secret_keys, vec![newest.key_id.clone()]);
    assert_eq!(revoked.updated_at, now4);
    assert_eq!(
        store
            .get_secret(&newer.key_id)
            .await
            .expect("revoked secret")
            .expect("revoked secret row")
            .revoked_at,
        Some(now4)
    );
    assert_eq!(
        store
            .revoke_endpoint_secret(SecretRevocation {
                endpoint_id: endpoint_id.clone(),
                key_id: newer.key_id.clone(),
                now: now4,
            })
            .await
            .expect_err("revoke twice"),
        WebhookError::NotFound
    );
    assert_eq!(
        store
            .revoke_endpoint_secret(SecretRevocation {
                endpoint_id: EndpointId::from("wh_ep_missing"),
                key_id: SecretKeyId::from("wh_sk_missing"),
                now: now4,
            })
            .await
            .expect_err("revoke missing endpoint"),
        WebhookError::NotFound
    );
}

#[tokio::test]
async fn sqlite_failures_increment_and_auto_disable() {
    let store = sqlite_store().await;
    let created = timestamp(0);
    let key = secret("wh_sk_one", created);
    let first_endpoint = endpoint(
        "owner_1",
        &["invoice.paid"],
        vec![key.key_id.clone()],
        created,
    );
    let endpoint_id = first_endpoint.id.clone();
    store.insert_secret(key).await.expect("insert secret");
    store
        .insert_endpoint(first_endpoint)
        .await
        .expect("insert endpoint");

    let now = timestamp(1_000);
    let first = store
        .record_endpoint_failure(&endpoint_id, 2, "too many\nfailures", now)
        .await
        .expect("first failure");
    assert!(!first.auto_disabled);
    assert_eq!(first.endpoint.consecutive_failures, 1);
    assert_eq!(first.endpoint.updated_at, now);
    assert!(first.endpoint.is_enabled());

    let success_at = timestamp(2_000);
    store
        .record_endpoint_success(&endpoint_id, success_at)
        .await
        .expect("record success");
    let after_success = store
        .get_endpoint(&endpoint_id)
        .await
        .expect("get endpoint")
        .expect("endpoint");
    assert_eq!(after_success.consecutive_failures, 0);
    assert_eq!(after_success.updated_at, success_at);

    let disable_at = timestamp(3_000);
    let disabled = store
        .record_endpoint_failure(&endpoint_id, 1, "too many\nfailures", disable_at)
        .await
        .expect("disable failure");
    assert!(disabled.auto_disabled);
    assert_eq!(disabled.endpoint.consecutive_failures, 1);
    assert!(!disabled.endpoint.is_enabled());
    assert_eq!(disabled.endpoint.disabled_at, Some(disable_at));
    assert_eq!(
        disabled.endpoint.disabled_reason.as_deref(),
        Some("too many failures")
    );

    let further_at = timestamp(4_000);
    let further = store
        .record_endpoint_failure(&endpoint_id, 1, "second reason", further_at)
        .await
        .expect("further failure");
    assert!(!further.auto_disabled);
    assert_eq!(further.endpoint.consecutive_failures, 2);
    assert_eq!(further.endpoint.disabled_at, Some(disable_at));
    assert_eq!(
        further.endpoint.disabled_reason.as_deref(),
        Some("too many failures")
    );
    assert_eq!(further.endpoint.updated_at, further_at);

    store
        .record_endpoint_success(&endpoint_id, timestamp(5_000))
        .await
        .expect("record success while disabled");
    let after = store
        .get_endpoint(&endpoint_id)
        .await
        .expect("endpoint")
        .expect("endpoint row");
    assert!(!after.is_enabled());
    assert_eq!(after.consecutive_failures, 0);

    let missing = EndpointId::from("wh_ep_missing");
    assert_eq!(
        store
            .record_endpoint_failure(&missing, 1, "missing", now)
            .await
            .expect_err("missing failure"),
        WebhookError::NotFound
    );
    store
        .record_endpoint_success(&missing, now)
        .await
        .expect("missing success is ignored");

    let threshold_zero = endpoint("owner_2", &["*"], Vec::new(), timestamp(6_000));
    let threshold_zero_id = threshold_zero.id.clone();
    store
        .insert_endpoint(threshold_zero)
        .await
        .expect("insert endpoint");
    let outcome = store
        .record_endpoint_failure(&threshold_zero_id, 0, "zero threshold", timestamp(7_000))
        .await
        .expect("threshold zero failure");
    assert!(outcome.auto_disabled);
    assert_eq!(outcome.endpoint.consecutive_failures, 1);

    let mut saturated = endpoint("owner_3", &["*"], Vec::new(), timestamp(8_000));
    saturated.consecutive_failures = u32::MAX;
    let saturated_id = saturated.id.clone();
    store
        .insert_endpoint(saturated)
        .await
        .expect("insert saturated endpoint");
    let outcome = store
        .record_endpoint_failure(&saturated_id, u32::MAX, "saturated", timestamp(9_000))
        .await
        .expect("saturating failure");
    assert_eq!(outcome.endpoint.consecutive_failures, u32::MAX);
    assert!(outcome.auto_disabled);
}

#[tokio::test]
async fn sqlite_concurrent_failure_records_do_not_lose_increments() {
    let store = sqlite_store().await;
    let created = timestamp(0);
    let endpoint = endpoint("owner_1", &["invoice.paid"], Vec::new(), created);
    let endpoint_id = endpoint.id.clone();
    store
        .insert_endpoint(endpoint)
        .await
        .expect("insert endpoint");

    let mut tasks = Vec::new();
    for _ in 0..8 {
        let store = store.clone();
        let endpoint_id = endpoint_id.clone();
        tasks.push(tokio::spawn(async move {
            store
                .record_endpoint_failure(&endpoint_id, 8, "failure limit", timestamp(1_000))
                .await
                .expect("failure")
        }));
    }
    let mut counts = Vec::new();
    let mut auto_disabled = 0;
    for task in tasks {
        let outcome = task.await.expect("join failure task");
        counts.push(outcome.endpoint.consecutive_failures);
        if outcome.auto_disabled {
            auto_disabled += 1;
        }
    }
    counts.sort_unstable();
    assert_eq!(counts, (1..=8).collect::<Vec<u32>>());
    assert_eq!(auto_disabled, 1);
    let final_endpoint = store
        .get_endpoint(&endpoint_id)
        .await
        .expect("get endpoint")
        .expect("endpoint");
    assert_eq!(final_endpoint.consecutive_failures, 8);
    assert!(!final_endpoint.is_enabled());
}

#[tokio::test]
async fn sqlite_retention_removes_only_terminal_rows_by_age_and_count() {
    let store = sqlite_store().await;
    let endpoint = EndpointId::from("wh_ep_retention");
    let other = EndpointId::from("wh_ep_other");
    for (id, endpoint_id, status, created) in [
        (
            "old_succeeded",
            endpoint.clone(),
            DeliveryStatus::Succeeded,
            timestamp(0),
        ),
        (
            "old_dead",
            endpoint.clone(),
            DeliveryStatus::DeadLettered,
            timestamp(1_000),
        ),
        (
            "boundary",
            endpoint.clone(),
            DeliveryStatus::Succeeded,
            timestamp(2_000),
        ),
        (
            "newer",
            endpoint.clone(),
            DeliveryStatus::Succeeded,
            timestamp(3_000),
        ),
        (
            "queued",
            endpoint.clone(),
            DeliveryStatus::Queued,
            timestamp(0),
        ),
        (
            "retrying",
            endpoint.clone(),
            DeliveryStatus::Failed,
            timestamp(0),
        ),
        (
            "other_old",
            other.clone(),
            DeliveryStatus::Succeeded,
            timestamp(1_000),
        ),
        (
            "other_new",
            other.clone(),
            DeliveryStatus::DeadLettered,
            timestamp(4_000),
        ),
    ] {
        let mut record = delivery(endpoint_id, status, created);
        record.id = DeliveryId::from(id);
        store
            .insert_delivery(record)
            .await
            .expect("insert delivery");
    }

    let report = store
        .purge_deliveries(DeliveryRetentionPolicy::new().older_than(timestamp(2_000)))
        .await
        .expect("age retention");
    assert_eq!(report.removed, 3);
    assert_eq!(report.removed_by_age, 3);
    assert_eq!(report.removed_by_count, 0);
    assert_eq!(report.remaining_terminal, 3);
    assert_eq!(report.retained_in_flight, 2);
    assert!(!report.limit_reached);
    for removed in ["old_succeeded", "old_dead", "other_old"] {
        assert!(
            store
                .get_delivery(&DeliveryId::from(removed))
                .await
                .unwrap()
                .is_none(),
            "{removed} should be removed by age"
        );
    }
    for kept in ["boundary", "newer", "other_new", "queued", "retrying"] {
        assert!(
            store
                .get_delivery(&DeliveryId::from(kept))
                .await
                .unwrap()
                .is_some(),
            "{kept} should be retained after age retention"
        );
    }

    let report = store
        .purge_deliveries(DeliveryRetentionPolicy::new().keep_newest_per_endpoint(1))
        .await
        .expect("count retention");
    assert_eq!(report.removed, 1);
    assert_eq!(report.removed_by_age, 0);
    assert_eq!(report.removed_by_count, 1);
    assert_eq!(report.remaining_terminal, 2);
    assert_eq!(report.retained_in_flight, 2);
    assert!(!report.limit_reached);
    assert!(
        store
            .get_delivery(&DeliveryId::from("boundary"))
            .await
            .unwrap()
            .is_none()
    );
    for kept in ["newer", "other_new", "queued", "retrying"] {
        assert!(
            store
                .get_delivery(&DeliveryId::from(kept))
                .await
                .unwrap()
                .is_some(),
            "{kept} should be retained after count retention"
        );
    }
}

#[tokio::test]
async fn sqlite_retention_runs_age_then_count_and_reports_the_limit() {
    let store = sqlite_store().await;
    let endpoint = EndpointId::from("wh_ep_sqlite_limit");
    for (id, created) in [
        ("one", timestamp(1_000)),
        ("two", timestamp(2_000)),
        ("three", timestamp(3_000)),
        ("four", timestamp(4_000)),
    ] {
        let mut record = delivery(endpoint.clone(), DeliveryStatus::Succeeded, created);
        record.id = DeliveryId::from(id);
        store
            .insert_delivery(record)
            .await
            .expect("insert delivery");
    }

    let policy = DeliveryRetentionPolicy::new()
        .older_than(timestamp(3_000))
        .keep_newest_per_endpoint(1);
    let report = store
        .purge_deliveries(policy.clone().max_removals(2))
        .await
        .expect("bounded retention");
    assert_eq!(report.removed, 2);
    assert_eq!(report.removed_by_age, 2);
    assert_eq!(report.removed_by_count, 0);
    assert_eq!(report.remaining_terminal, 2);
    assert!(report.limit_reached);

    let report = store
        .purge_deliveries(policy.max_removals(10))
        .await
        .expect("continued retention");
    assert_eq!(report.removed, 1);
    assert_eq!(report.removed_by_age, 0);
    assert_eq!(report.removed_by_count, 1);
    assert_eq!(report.remaining_terminal, 1);
    assert!(!report.limit_reached);
    assert!(
        store
            .get_delivery(&DeliveryId::from("four"))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn sqlite_redelivery_round_trips_a_new_delivery_and_job() {
    let store = sqlite_store().await;
    let created = timestamp(0);
    let key = secret("wh_sk_redelivery", created);
    store
        .insert_secret(key.clone())
        .await
        .expect("insert secret");
    let endpoint = endpoint(
        "owner_1",
        &["invoice.paid"],
        vec![key.key_id.clone()],
        created,
    );
    store
        .insert_endpoint(endpoint.clone())
        .await
        .expect("insert endpoint");

    let mut original = delivery(
        endpoint.id.clone(),
        DeliveryStatus::DeadLettered,
        timestamp(10_000),
    );
    original.id = DeliveryId::from("wh_dlv_redelivery_original");
    original.attempts = 2;
    original.last_status_code = Some(500);
    original.last_error = Some("webhook endpoint returned HTTP 500".to_owned());
    original.job_id = Some(JobId::from("wh_job_original".to_owned()));
    original.completed_at = Some(timestamp(10_000));
    store
        .insert_delivery(original.clone())
        .await
        .expect("insert original delivery");

    let dispatcher =
        WebhookDispatcher::new(store.clone(), JobClient::memory(), WebhookConfig::default())
            .unwrap();
    let redelivery = dispatcher
        .redeliver_delivery(&original.id)
        .await
        .expect("redelivery");
    assert_ne!(redelivery.id, original.id);
    assert_eq!(redelivery.endpoint_id, original.endpoint_id);
    assert_eq!(redelivery.event_id, original.event_id);
    assert_eq!(redelivery.status, DeliveryStatus::Queued);
    assert_eq!(redelivery.attempts, 0);
    assert!(redelivery.last_status_code.is_none());
    assert!(redelivery.last_error.is_none());
    assert!(redelivery.job_id.is_some());
    assert_eq!(
        store
            .get_delivery(&redelivery.id)
            .await
            .expect("get redelivery"),
        Some(redelivery.clone())
    );
    assert_eq!(
        store
            .get_delivery(&original.id)
            .await
            .expect("get original"),
        Some(original)
    );
    let job = dispatcher
        .job_client()
        .get(redelivery.job_id.as_ref().unwrap())
        .await
        .expect("get job")
        .expect("job");
    assert_eq!(job.status, JobStatus::Queued);
}

#[tokio::test]
async fn atomic_endpoint_creation_and_deletion_commit_together() {
    let store = sqlite_store().await;
    let created = timestamp(0);
    let first_secret = secret("wh_sk_atomic_one", created);
    let first_endpoint = endpoint(
        "owner_1",
        &["invoice.paid"],
        vec![first_secret.key_id.clone()],
        created,
    );
    let first_endpoint_id = first_endpoint.id.clone();
    store
        .insert_endpoint_with_secret(first_endpoint.clone(), first_secret.clone())
        .await
        .expect("atomic endpoint creation");
    assert_eq!(
        store
            .get_endpoint(&first_endpoint_id)
            .await
            .expect("get endpoint"),
        Some(first_endpoint.clone())
    );
    assert!(
        store
            .get_secret(&first_secret.key_id)
            .await
            .expect("get secret")
            .is_some()
    );

    // A duplicate endpoint id must roll back the new secret inserted earlier
    // in the same transaction.
    let orphan_secret = secret("wh_sk_atomic_orphan", created);
    let mut duplicate_endpoint = endpoint(
        "owner_1",
        &["invoice.paid"],
        vec![orphan_secret.key_id.clone()],
        created,
    );
    duplicate_endpoint.id = first_endpoint_id.clone();
    let error = store
        .insert_endpoint_with_secret(duplicate_endpoint, orphan_secret.clone())
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::Conflict(_)));
    assert!(
        store
            .get_secret(&orphan_secret.key_id)
            .await
            .expect("get orphan secret")
            .is_none()
    );
    assert_eq!(
        store
            .get_endpoint(&first_endpoint_id)
            .await
            .expect("get original endpoint"),
        Some(first_endpoint)
    );

    // A duplicate secret key id must roll back the new endpoint inserted after
    // it, and must not disturb the existing endpoint or secret.
    let second_endpoint = endpoint(
        "owner_2",
        &["invoice.paid"],
        vec![first_secret.key_id.clone()],
        timestamp(1_000),
    );
    let second_endpoint_id = second_endpoint.id.clone();
    let error = store
        .insert_endpoint_with_secret(second_endpoint, first_secret.clone())
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::Conflict(_)));
    assert!(
        store
            .get_endpoint(&second_endpoint_id)
            .await
            .expect("get rolled-back endpoint")
            .is_none()
    );
    assert!(
        store
            .get_secret(&first_secret.key_id)
            .await
            .expect("get original secret")
            .is_some()
    );

    store
        .delete_endpoint_with_secrets(
            &first_endpoint_id,
            std::slice::from_ref(&first_secret.key_id),
        )
        .await
        .expect("atomic endpoint deletion");
    assert!(
        store
            .get_endpoint(&first_endpoint_id)
            .await
            .expect("get deleted endpoint")
            .is_none()
    );
    assert!(
        store
            .get_secret(&first_secret.key_id)
            .await
            .expect("get deleted secret")
            .is_none()
    );
}

#[tokio::test]
async fn recording_a_delivery_job_does_not_clobber_progress() {
    let store = sqlite_store().await;
    let pending = delivery(EndpointId::generate(), DeliveryStatus::Queued, timestamp(0));
    store
        .insert_delivery(pending.clone())
        .await
        .expect("insert pending delivery");
    let first_job = JobId::from("job_first".to_owned());
    let linked = store
        .record_delivery_job(&pending.id, &first_job, timestamp(1))
        .await
        .expect("record job")
        .expect("link stored");
    assert_eq!(linked.job_id.as_ref(), Some(&first_job));
    // A second link must not replace the first job id.
    assert!(
        store
            .record_delivery_job(
                &pending.id,
                &JobId::from("job_second".to_owned()),
                timestamp(2)
            )
            .await
            .expect("record second job")
            .is_none()
    );
    let stored = store
        .get_delivery(&pending.id)
        .await
        .expect("get pending")
        .expect("pending row");
    assert_eq!(stored.job_id.as_ref(), Some(&first_job));

    // A late job link must not turn a terminal delivery back into queued.
    let terminal = delivery(
        EndpointId::generate(),
        DeliveryStatus::Succeeded,
        timestamp(3),
    );
    store
        .insert_delivery(terminal.clone())
        .await
        .expect("insert terminal delivery");
    assert!(
        store
            .record_delivery_job(
                &terminal.id,
                &JobId::from("job_late".to_owned()),
                timestamp(4)
            )
            .await
            .expect("record late job")
            .is_none()
    );
    let stored = store
        .get_delivery(&terminal.id)
        .await
        .expect("get terminal")
        .expect("terminal row");
    assert_eq!(stored.status, DeliveryStatus::Succeeded);
    assert!(stored.job_id.is_none());
}
