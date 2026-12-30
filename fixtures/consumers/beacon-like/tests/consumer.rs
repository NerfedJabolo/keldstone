//! End-to-end checks for the multi-crate consumer fixture.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use beacon_like_consumer::{
    Ack, AppServices, ConsumerContext, Item, ItemCreatedJob, build_app, build_context,
    subscribe_item_created, webhook_worker,
};
use keldstone::ServerConfig;
use keldstone::http::StatusCode;
use keldstone::testing::{TestClient, TestServer};
use keldstone_audit::AuditQuery;
use keldstone_http_client::{HttpClient, UrlPolicy};
use keldstone_jobs::{JobStatus, Worker};
use keldstone_testkit::{MockResponse, MockUpstream};
use keldstone_webhook::{timestamped_signature, verify_timestamped_signature};
use keldstone_webhooks::{DeliveryFilter, DeliveryStatus, SIGNATURE_HEADER, TIMESTAMP_HEADER};
use serde_json::{Value, json};
use sqlx::sqlite::SqlitePoolOptions;

struct Harness {
    client: TestClient<ConsumerContext>,
    services: AppServices,
}

async fn harness() -> Harness {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("connect in-memory SQLite");
    let (context, services) = build_context(pool).await.expect("build consumer context");
    let app = build_app(context, &services).expect("build consumer app");
    Harness {
        client: TestClient::new(app),
        services,
    }
}

async fn register_and_login(
    client: &TestClient<ConsumerContext>,
    email: &str,
    password: &str,
) -> String {
    let register = client
        .post("/auth/register")
        .json(&json!({ "email": email, "password": password }))
        .expect("encode register request")
        .send()
        .await
        .expect("register");
    assert!(
        register.status().is_success(),
        "register failed with {}: {}",
        register.status(),
        register.text().unwrap_or_default()
    );
    let login = client
        .post("/auth/login")
        .json(&json!({ "email": email, "password": password }))
        .expect("encode login request")
        .send()
        .await
        .expect("login");
    assert_eq!(
        login.status(),
        StatusCode::OK,
        "login failed with {}: {}",
        login.status(),
        login.text().unwrap_or_default()
    );
    let cookie = login
        .header_str("set-cookie")
        .expect("login sets a session cookie");
    let pair = cookie.split(';').next().expect("cookie pair");
    pair.strip_prefix("consumer_session=")
        .expect("consumer_session cookie")
        .to_owned()
}

async fn create_org(client: &TestClient<ConsumerContext>, cookie: &str, name: &str) -> String {
    let response = client
        .post("/orgs")
        .cookie("consumer_session", cookie)
        .json(&json!({ "name": name }))
        .expect("encode organization request")
        .send()
        .await
        .expect("create organization");
    assert!(
        response.status().is_success(),
        "create organization failed with {}: {}",
        response.status(),
        response.text().unwrap_or_default()
    );
    response.json::<Value>().expect("organization json")["id"]
        .as_str()
        .expect("organization id")
        .to_owned()
}

async fn create_item(
    client: &TestClient<ConsumerContext>,
    cookie: &str,
    org_id: &str,
    body: &Value,
    idempotency_key: Option<&str>,
) -> keldstone::testing::TestResponse {
    let mut request = client
        .post("/api/v1/items")
        .cookie("consumer_session", cookie)
        .header("x-organization-id", org_id);
    if let Some(key) = idempotency_key {
        request = request.header("idempotency-key", key);
    }
    request
        .json(body)
        .expect("encode item request")
        .send()
        .await
        .expect("create item")
}

#[tokio::test]
async fn auth_org_rbac_idempotency_jobs_and_audit_flow() {
    let h = harness().await;

    let owner_cookie = register_and_login(
        &h.client,
        "owner@beacon-like.test",
        "correct-horse-battery-staple",
    )
    .await;
    let member_cookie = register_and_login(
        &h.client,
        "member@beacon-like.test",
        "correct-horse-battery-staple",
    )
    .await;
    let org_id = create_org(&h.client, &owner_cookie, "Beacon Like").await;

    let invite = h
        .client
        .post(&format!("/orgs/{org_id}/invitations"))
        .cookie("consumer_session", &owner_cookie)
        .json(&json!({ "email": "member@beacon-like.test", "role": "member" }))
        .expect("encode invitation request")
        .send()
        .await
        .expect("invite member");
    assert!(
        invite.status().is_success(),
        "invite failed with {}: {}",
        invite.status(),
        invite.text().unwrap_or_default()
    );
    let token = invite.json::<Value>().expect("invitation json")["token"]
        .as_str()
        .expect("invitation token")
        .to_owned();
    let accept = h
        .client
        .post("/orgs/invitations/accept")
        .cookie("consumer_session", &member_cookie)
        .json(&json!({ "token": token }))
        .expect("encode invitation acceptance")
        .send()
        .await
        .expect("accept invitation");
    assert!(
        accept.status().is_success(),
        "accept failed with {}: {}",
        accept.status(),
        accept.text().unwrap_or_default()
    );

    let body = json!({ "name": "First widget", "tags": ["alpha", "beta"] });
    let first = create_item(&h.client, &owner_cookie, &org_id, &body, Some("item-key-1")).await;
    assert_eq!(first.status(), StatusCode::CREATED);
    let first_item: Item = first.json().expect("created item json");
    assert_eq!(first_item.name, "First widget");
    assert_eq!(first_item.tags, vec!["alpha", "beta"]);

    let replay = create_item(&h.client, &owner_cookie, &org_id, &body, Some("item-key-1")).await;
    assert_eq!(replay.status(), StatusCode::CREATED);
    let replayed_item: Item = replay.json().expect("replayed item json");
    assert_eq!(replay.header_str("idempotent-replayed"), Some("true"));
    assert_eq!(replayed_item.id, first_item.id);

    let fetched = h
        .client
        .get(&format!("/api/v1/items/{}", first_item.id))
        .cookie("consumer_session", &owner_cookie)
        .header("x-organization-id", &org_id)
        .send()
        .await
        .expect("get item");
    assert_eq!(fetched.status(), StatusCode::OK);
    assert_eq!(
        fetched.json::<Item>().expect("fetched item json").name,
        "First widget"
    );

    let member_item = create_item(
        &h.client,
        &member_cookie,
        &org_id,
        &json!({ "name": "Member widget" }),
        None,
    )
    .await;
    assert_eq!(member_item.status(), StatusCode::CREATED);

    let owner_ping = h
        .client
        .get("/api/v1/admin/ping")
        .cookie("consumer_session", &owner_cookie)
        .header("x-organization-id", &org_id)
        .send()
        .await
        .expect("owner admin ping");
    assert_eq!(owner_ping.status(), StatusCode::OK);
    assert!(owner_ping.json::<Ack>().expect("ping json").ok);

    let member_ping = h
        .client
        .get("/api/v1/admin/ping")
        .cookie("consumer_session", &member_cookie)
        .header("x-organization-id", &org_id)
        .send()
        .await
        .expect("member admin ping");
    assert_eq!(member_ping.status(), StatusCode::FORBIDDEN);

    let unauthenticated = h
        .client
        .get("/api/v1/admin/ping")
        .header("x-organization-id", &org_id)
        .send()
        .await
        .expect("unauthenticated admin ping");
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

    let runs = Arc::new(AtomicUsize::new(0));
    let worker = Worker::new(h.services.jobs.clone(), Arc::clone(&runs))
        .register::<ItemCreatedJob, _, _>(|context, job| {
            let runs = Arc::clone(context.state());
            async move {
                assert!(!job.item_id.is_empty());
                assert!(!job.org_id.is_empty());
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        });
    assert!(worker.run_once().await.expect("run item worker"));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let jobs = h
        .services
        .jobs
        .list(keldstone_jobs::JobFilter {
            limit: Some(10),
            ..Default::default()
        })
        .await
        .expect("list jobs");
    assert!(jobs.iter().any(|job| job.status == JobStatus::Completed));

    let audit = h
        .services
        .audit
        .query(AuditQuery::new().with_action("item.created"))
        .await
        .expect("query audit");
    assert!(!audit.is_empty(), "item creation must be audited");
    assert!(h.services.flags.is_enabled("item_tags"));
}

#[tokio::test]
async fn signed_inbound_webhook_verifies_and_rejects_replays() {
    let h = harness().await;
    let body = json!({ "message": "alert from an external provider" });
    let encoded = serde_json::to_vec(&body).expect("encode alert body");
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_secs()
        .to_string();
    let signature =
        timestamped_signature(h.services.inbound_secret.as_bytes(), &timestamp, &encoded);

    let accepted = h
        .client
        .post("/api/v1/ingest/alerts")
        .header("content-type", "application/json")
        .header("x-consumer-timestamp", &timestamp)
        .header("x-consumer-signature", &signature)
        .body(encoded.clone())
        .send()
        .await
        .expect("send signed alert");
    assert_eq!(accepted.status(), StatusCode::OK);
    assert!(accepted.json::<Ack>().expect("alert ack").ok);

    let replayed = h
        .client
        .post("/api/v1/ingest/alerts")
        .header("content-type", "application/json")
        .header("x-consumer-timestamp", &timestamp)
        .header("x-consumer-signature", &signature)
        .body(encoded.clone())
        .send()
        .await
        .expect("replay signed alert");
    assert_eq!(replayed.status(), StatusCode::UNAUTHORIZED);

    let mut tampered = encoded;
    tampered.extend_from_slice(b" ");
    let rejected = h
        .client
        .post("/api/v1/ingest/alerts")
        .header("content-type", "application/json")
        .header("x-consumer-timestamp", &timestamp)
        .header("x-consumer-signature", &signature)
        .body(tampered)
        .send()
        .await
        .expect("send tampered alert");
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn outbound_item_webhook_is_signed_and_delivered() {
    let h = harness().await;
    let owner_cookie = register_and_login(
        &h.client,
        "webhook@beacon-like.test",
        "correct-horse-battery-staple",
    )
    .await;
    let org_id = create_org(&h.client, &owner_cookie, "Webhook Org").await;

    let upstream = MockUpstream::start().await.expect("start mock upstream");
    upstream.queue(MockResponse::new(StatusCode::OK));
    let endpoint = subscribe_item_created(
        &h.services,
        &org_id,
        &format!("{}/hooks/item", upstream.base_url()),
    )
    .await
    .expect("create webhook endpoint");

    let created = create_item(
        &h.client,
        &owner_cookie,
        &org_id,
        &json!({ "name": "Webhook item" }),
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let item: Item = created.json().expect("created item json");

    let deliveries = h
        .services
        .webhooks
        .deliveries(
            DeliveryFilter::default()
                .endpoint(endpoint.endpoint.id.clone())
                .limit(10),
        )
        .await
        .expect("list deliveries");
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].status, DeliveryStatus::Queued);

    let worker = webhook_worker(&h.services);
    assert!(worker.run_once().await.expect("run webhook worker"));

    let delivery = h
        .services
        .webhooks
        .delivery(&deliveries[0].id)
        .await
        .expect("load delivery")
        .expect("delivery record");
    assert_eq!(delivery.status, DeliveryStatus::Succeeded);

    let requests = upstream.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    let timestamp = request
        .header_str(TIMESTAMP_HEADER)
        .expect("timestamp header");
    let signature = request
        .header_str(SIGNATURE_HEADER)
        .expect("signature header");
    assert!(verify_timestamped_signature(
        endpoint.secret.secret.as_bytes(),
        timestamp,
        &request.body,
        signature
    ));
    let payload: Value = serde_json::from_slice(&request.body).expect("webhook payload json");
    assert_eq!(payload["topic"], "item.created");
    assert_eq!(payload["data"]["id"], item.id);
    upstream.shutdown().await.expect("shutdown mock upstream");
}

#[tokio::test]
async fn panel_health_ready_metrics_and_openapi_are_served() {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("connect in-memory SQLite");
    let (context, services) = build_context(pool).await.expect("build consumer context");
    let app = build_app(context, &services).expect("build consumer app");
    let server = TestServer::start_with_config(app, ServerConfig::default())
        .await
        .expect("start server");
    let base = server.base_url().to_owned();
    let http = HttpClient::builder()
        .url_policy(UrlPolicy::public_only().allow_host("127.0.0.1"))
        .build()
        .expect("build HTTP client");

    for path in [
        "/healthz",
        "/readyz",
        "/metrics",
        "/openapi.json",
        "/docs",
        "/_keldstone/",
    ] {
        let response = http
            .get(format!("{base}{path}"))
            .send()
            .await
            .unwrap_or_else(|error| panic!("GET {path} failed: {error}"));
        assert_eq!(response.status(), StatusCode::OK, "GET {path}");
    }
    let openapi = http
        .get(format!("{base}/openapi.json"))
        .send()
        .await
        .expect("GET openapi");
    let text = openapi.text().expect("openapi text");
    assert!(
        text.contains("createItem"),
        "openapi is missing createItem: {text}"
    );

    server.shutdown().await.expect("shutdown server");
}
