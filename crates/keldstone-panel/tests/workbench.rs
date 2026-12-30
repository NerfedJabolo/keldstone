#![cfg(any(
    feature = "webhooks",
    feature = "audit",
    feature = "flags",
    feature = "migrations"
))]
#![allow(dead_code)]

use std::net::SocketAddr;
use std::time::Duration;

use keldstone::App;
use keldstone::testing::TestServer;
use keldstone_panel::Panel;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const CSRF_HEADER: &str = "x-keldstone-panel-csrf";

struct RawResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RawResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).expect("utf-8 response")
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("json response")
    }
}

async fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> RawResponse {
    let mut wire =
        format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    for (name, value) in headers {
        wire.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        wire.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    wire.push_str("\r\n");

    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream.write_all(wire.as_bytes()).await.expect("write");
    if !body.is_empty() {
        stream.write_all(body).await.expect("write body");
    }
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut raw))
        .await
        .expect("response timeout")
        .expect("read");
    let boundary = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response boundary");
    let head = String::from_utf8_lossy(&raw[..boundary]);
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .expect("status");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let mut response = RawResponse {
        status,
        headers,
        body: raw[boundary + 4..].to_vec(),
    };
    if response
        .header("transfer-encoding")
        .is_some_and(|value| value.eq_ignore_ascii_case("chunked"))
    {
        response.body = decode_chunked(&response.body);
    }
    response
}

fn decode_chunked(mut body: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::new();
    while let Some(line_end) = body.windows(2).position(|window| window == b"\r\n") {
        let Some(size) = std::str::from_utf8(&body[..line_end])
            .ok()
            .and_then(|line| usize::from_str_radix(line.trim(), 16).ok())
        else {
            break;
        };
        body = &body[line_end + 2..];
        if size == 0 || body.len() < size + 2 {
            break;
        }
        decoded.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
    decoded
}

async fn csrf_token(addr: SocketAddr) -> String {
    let meta = send(addr, "GET", "/_keldstone/api/meta.json", &[], b"").await;
    assert_eq!(meta.status, 200);
    let meta = meta.json();
    assert_eq!(meta["features"]["mutations"]["enabled"], true);
    meta["features"]["mutations"]["csrfToken"]
        .as_str()
        .expect("csrf token")
        .to_owned()
}

#[tokio::test]
async fn workbench_assets_are_embedded_and_same_origin() {
    let mut app = App::new(());
    Panel::new().mount(&mut app, "/_keldstone").expect("mount");
    let server = TestServer::start(app).await.expect("start");
    for path in [
        "assets/modules/workbench.js",
        "assets/modules/webhooks.js",
        "assets/modules/audit.js",
        "assets/modules/flags.js",
        "assets/modules/migrations.js",
    ] {
        let response = send(
            server.addr(),
            "GET",
            &format!("/_keldstone/{path}"),
            &[],
            b"",
        )
        .await;
        assert_eq!(response.status, 200, "{path}");
        assert_eq!(
            response.header("content-type"),
            Some("text/javascript; charset=utf-8"),
            "{path}"
        );
        assert!(!response.text().is_empty(), "{path}");
    }
    let script = send(
        server.addr(),
        "GET",
        "/_keldstone/assets/panel.js",
        &[],
        b"",
    )
    .await;
    assert!(script.text().contains("modules/workbench.js"));
    assert!(script.text().contains("renderWebhooksView"));
    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn unconfigured_workbench_endpoints_are_not_registered() {
    let mut app = App::new(());
    Panel::new().mount(&mut app, "/_keldstone").expect("mount");
    let server = TestServer::start(app).await.expect("start");
    let meta = send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"").await;
    let meta = meta.json();
    for feature in ["webhooks", "audit", "flags", "migrations"] {
        assert_eq!(meta["features"][feature]["configured"], false, "{feature}");
    }
    for path in [
        "/_keldstone/api/webhooks/endpoints.json",
        "/_keldstone/api/webhooks/deliveries.json",
        "/_keldstone/api/audit.json",
        "/_keldstone/api/flags.json",
        "/_keldstone/api/migrations.json",
    ] {
        let response = send(server.addr(), "GET", path, &[], b"").await;
        assert_eq!(response.status, 404, "{path}");
    }
    server.shutdown().await.expect("shutdown");
}

#[cfg(feature = "webhooks")]
mod webhooks {
    use super::*;
    use keldstone_jobs::JobClient;
    use keldstone_webhooks::{
        DeliveryFilter, DeliveryId, DeliveryStatus, MemoryWebhookStore, NewWebhookEndpoint,
        WebhookConfig, WebhookDelivery, WebhookDispatcher, WebhookEvent, WebhookStore,
    };

    fn dispatcher() -> (MemoryWebhookStore, WebhookDispatcher) {
        let store = MemoryWebhookStore::new();
        let dispatcher =
            WebhookDispatcher::new(store.clone(), JobClient::memory(), WebhookConfig::default())
                .expect("dispatcher");
        (store, dispatcher)
    }

    #[tokio::test]
    async fn webhooks_view_requires_configuration_and_never_exposes_secrets() {
        let mut app = App::new(());
        Panel::new().mount(&mut app, "/_keldstone").expect("mount");
        let server = TestServer::start(app).await.expect("start");
        let meta = send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"").await;
        assert_eq!(meta.json()["features"]["webhooks"]["configured"], false);
        let missing = send(
            server.addr(),
            "GET",
            "/_keldstone/api/webhooks/endpoints.json",
            &[],
            b"",
        )
        .await;
        assert_eq!(missing.status, 404);
        server.shutdown().await.expect("shutdown");

        let (_store, dispatcher) = dispatcher();
        let created = dispatcher
            .create_endpoint(NewWebhookEndpoint::new(
                "owner-1",
                "https://example.com/hooks?token=TOP-SECRET-URL",
                ["invoice.paid"],
            ))
            .await
            .expect("endpoint");
        let raw_secret = created.secret.secret.clone();
        for index in 0..3 {
            dispatcher
                .dispatch(WebhookEvent::new(
                    "owner-1",
                    "invoice.paid",
                    serde_json::json!({"secret": "TOP-SECRET-PAYLOAD", "index": index}),
                ))
                .await
                .expect("dispatch");
        }
        let mut app = App::new(());
        Panel::new()
            .with_webhooks(dispatcher)
            .mount(&mut app, "/_keldstone")
            .expect("mount");
        let server = TestServer::start(app).await.expect("start");
        let meta = send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"").await;
        let meta = meta.json();
        assert_eq!(meta["features"]["webhooks"]["configured"], true);
        assert_eq!(meta["features"]["webhooks"]["mutable"], false);
        assert_eq!(meta["features"]["mutations"]["enabled"], false);

        let endpoints = send(
            server.addr(),
            "GET",
            "/_keldstone/api/webhooks/endpoints.json",
            &[],
            b"",
        )
        .await;
        assert_eq!(endpoints.status, 200);
        let body = endpoints.text();
        assert!(!body.contains("TOP-SECRET"), "{body}");
        assert!(!body.contains("example.com"), "{body}");
        assert!(!body.contains(&raw_secret), "{body}");
        let json = endpoints.json();
        let endpoint = &json["endpoints"][0];
        assert_eq!(endpoint["ownerId"], "owner-1");
        assert_eq!(endpoint["enabled"], true);
        assert_eq!(endpoint["secretKeyCount"], 1);
        assert_eq!(endpoint["subscribedTopics"][0], "invoice.paid");
        assert!(endpoint.get("url").is_none());
        assert!(endpoint.get("secret").is_none());

        let filtered_endpoints = send(
            server.addr(),
            "GET",
            "/_keldstone/api/webhooks/endpoints.json?owner=owner-1&topic=invoice.paid&limit=1",
            &[],
            b"",
        )
        .await;
        assert_eq!(filtered_endpoints.status, 200);
        assert_eq!(
            filtered_endpoints.json()["endpoints"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let no_endpoints = send(
            server.addr(),
            "GET",
            "/_keldstone/api/webhooks/endpoints.json?owner=missing",
            &[],
            b"",
        )
        .await;
        assert!(
            no_endpoints.json()["endpoints"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let deliveries = send(
            server.addr(),
            "GET",
            "/_keldstone/api/webhooks/deliveries.json?limit=1",
            &[],
            b"",
        )
        .await;
        assert_eq!(deliveries.status, 200);
        let body = deliveries.text();
        assert!(!body.contains("TOP-SECRET"), "{body}");
        let json = deliveries.json();
        assert_eq!(json["deliveries"].as_array().unwrap().len(), 1);
        assert_eq!(json["pagination"]["limit"], 1);
        assert_eq!(json["pagination"]["hasMore"], true);
        let delivery = &json["deliveries"][0];
        assert_eq!(delivery["status"], "queued");
        assert_eq!(delivery["attempts"], 0);
        assert!(delivery.get("payload").is_none());
        assert!(delivery.get("lastError").is_some());

        let second = send(
            server.addr(),
            "GET",
            "/_keldstone/api/webhooks/deliveries.json?limit=1&offset=1&status=queued",
            &[],
            b"",
        )
        .await;
        assert_eq!(second.status, 200);
        assert_eq!(second.json()["deliveries"].as_array().unwrap().len(), 1);
        assert_ne!(
            second.json()["deliveries"][0]["id"],
            json["deliveries"][0]["id"]
        );

        let filtered = send(
            server.addr(),
            "GET",
            "/_keldstone/api/webhooks/deliveries.json?status=dead_lettered",
            &[],
            b"",
        )
        .await;
        assert_eq!(filtered.status, 200);
        assert!(filtered.json()["deliveries"].as_array().unwrap().is_empty());
        let invalid_status = send(
            server.addr(),
            "GET",
            "/_keldstone/api/webhooks/deliveries.json?status=unknown",
            &[],
            b"",
        )
        .await;
        assert_eq!(invalid_status.status, 400);
        assert_eq!(invalid_status.json()["error"]["code"], "invalid_status");
        let invalid_limit = send(
            server.addr(),
            "GET",
            "/_keldstone/api/webhooks/deliveries.json?limit=nope",
            &[],
            b"",
        )
        .await;
        assert_eq!(invalid_limit.status, 400);
        assert_eq!(invalid_limit.json()["error"]["code"], "invalid_query");

        let mutation_off = send(
            server.addr(),
            "POST",
            &format!(
                "/_keldstone/api/webhooks/deliveries/{}/redeliver.json",
                created.endpoint.id
            ),
            &[("Origin", "http://127.0.0.1")],
            b"",
        )
        .await;
        assert_eq!(mutation_off.status, 404);
        server.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn webhook_redelivery_requires_opt_in_origin_and_csrf() {
        let (store, dispatcher) = dispatcher();
        let created = dispatcher
            .create_endpoint(NewWebhookEndpoint::new(
                "owner-1",
                "https://example.com/hooks",
                ["invoice.paid"],
            ))
            .await
            .expect("endpoint");
        let now = std::time::SystemTime::now();
        let original_id = DeliveryId::generate();
        store
            .insert_delivery(WebhookDelivery {
                id: original_id.clone(),
                endpoint_id: created.endpoint.id.clone(),
                event_id: "evt_test".to_owned(),
                topic: "invoice.paid".to_owned(),
                payload: serde_json::json!({"secret": "TOP-SECRET-PAYLOAD"}),
                status: DeliveryStatus::DeadLettered,
                attempts: 3,
                last_status_code: Some(500),
                last_error: Some("receiver returned status 500".to_owned()),
                job_id: None,
                created_at: now,
                updated_at: now,
                completed_at: Some(now),
            })
            .await
            .expect("delivery");

        let mut app = App::new(());
        Panel::new()
            .allow_mutations()
            .with_webhooks(dispatcher.clone())
            .mount(&mut app, "/_keldstone")
            .expect("mount");
        let server = TestServer::start(app).await.expect("start");
        let token = csrf_token(server.addr()).await;
        let path = format!("/_keldstone/api/webhooks/deliveries/{original_id}/redeliver.json");

        let no_origin = send(
            server.addr(),
            "POST",
            &path,
            &[(CSRF_HEADER, token.as_str())],
            b"",
        )
        .await;
        assert_eq!(no_origin.status, 403);
        assert_eq!(no_origin.json()["error"]["code"], "origin_rejected");

        let wrong_origin = send(
            server.addr(),
            "POST",
            &path,
            &[
                ("Origin", "http://evil.test"),
                (CSRF_HEADER, token.as_str()),
            ],
            b"",
        )
        .await;
        assert_eq!(wrong_origin.status, 403);
        assert_eq!(wrong_origin.json()["error"]["code"], "origin_rejected");

        let no_csrf = send(
            server.addr(),
            "POST",
            &path,
            &[("Origin", "http://127.0.0.1")],
            b"",
        )
        .await;
        assert_eq!(no_csrf.status, 403);
        assert_eq!(no_csrf.json()["error"]["code"], "csrf_rejected");

        let cross_site = send(
            server.addr(),
            "POST",
            &path,
            &[
                ("Origin", "http://127.0.0.1"),
                ("Sec-Fetch-Site", "cross-site"),
                (CSRF_HEADER, token.as_str()),
            ],
            b"",
        )
        .await;
        assert_eq!(cross_site.status, 403);
        assert_eq!(cross_site.json()["error"]["code"], "origin_rejected");

        let accepted = send(
            server.addr(),
            "POST",
            &path,
            &[
                ("Origin", "http://127.0.0.1"),
                ("Sec-Fetch-Site", "same-origin"),
                (CSRF_HEADER, token.as_str()),
            ],
            b"",
        )
        .await;
        assert_eq!(accepted.status, 200);
        let body = accepted.text();
        assert!(!body.contains("TOP-SECRET"), "{body}");
        let json = accepted.json();
        assert_eq!(json["redelivered"], true);
        assert_eq!(json["originalDeliveryId"], original_id.as_str());
        let new_id = json["delivery"]["id"].as_str().expect("new id").to_owned();
        assert_ne!(new_id, original_id.as_str());
        assert_eq!(json["delivery"]["status"], "queued");
        assert!(json["delivery"].get("payload").is_none());

        let in_flight = send(
            server.addr(),
            "POST",
            &format!("/_keldstone/api/webhooks/deliveries/{new_id}/redeliver.json"),
            &[
                ("Origin", "http://127.0.0.1"),
                (CSRF_HEADER, token.as_str()),
            ],
            b"",
        )
        .await;
        assert_eq!(in_flight.status, 409);
        assert_eq!(in_flight.json()["error"]["code"], "webhook_in_flight");

        let original = dispatcher
            .deliveries(DeliveryFilter::default().status(DeliveryStatus::DeadLettered))
            .await
            .expect("deliveries");
        assert!(original.iter().any(|delivery| delivery.id == original_id));
        let s = created.secret.secret.clone();
        assert!(!accepted.text().contains(&s));
        server.shutdown().await.expect("shutdown");
    }
}

#[cfg(feature = "audit")]
mod audit {
    use super::*;
    use keldstone_audit::{AuditActor, AuditEvent, AuditLog, AuditOutcome, MemoryAuditSink};

    fn event(
        id: &str,
        timestamp: u64,
        actor: AuditActor,
        action: &str,
        outcome: AuditOutcome,
    ) -> AuditEvent {
        let mut event = AuditEvent::new(actor, action, outcome);
        event.id = id.to_owned();
        event.timestamp = timestamp;
        event
    }

    #[tokio::test]
    async fn audit_view_filters_paginates_and_shapes_events() {
        let log = AuditLog::new(MemoryAuditSink::new(32));
        let first = event(
            "evt-1",
            100,
            AuditActor::User("user-1".to_owned()),
            "invoice.paid",
            AuditOutcome::Success,
        )
        .with_target("invoice-1")
        .with_request_id("req-1")
        .with_metadata("source", "test");
        let second = event(
            "evt-2",
            200,
            AuditActor::ApiKey("key-1".to_owned()),
            "user.login",
            AuditOutcome::Denied,
        );
        let third = event(
            "evt-3",
            300,
            AuditActor::System,
            "invoice.paid",
            AuditOutcome::Success,
        );
        log.record(first).await;
        log.record(second).await;
        log.record(third).await;

        let mut app = App::new(());
        Panel::new()
            .with_audit(log.clone())
            .mount(&mut app, "/_keldstone")
            .expect("mount");
        let server = TestServer::start(app).await.expect("start");

        let meta = send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"").await;
        assert_eq!(meta.json()["features"]["audit"]["configured"], true);

        let all = send(server.addr(), "GET", "/_keldstone/api/audit.json", &[], b"").await;
        assert_eq!(all.status, 200);
        let json = all.json();
        assert_eq!(json["enabled"], true);
        let events = json["events"].as_array().expect("events");
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["id"], "evt-3");
        let first = events
            .iter()
            .find(|event| event["id"] == "evt-1")
            .expect("event");
        assert_eq!(first["actor"]["kind"], "user");
        assert_eq!(first["actor"]["id"], "user-1");
        assert_eq!(first["action"], "invoice.paid");
        assert_eq!(first["target"], "invoice-1");
        assert_eq!(first["outcome"], "success");
        assert_eq!(first["requestId"], "req-1");
        assert_eq!(first["metadata"]["source"], "test");
        assert!(first.get("request_id").is_none());

        let action = send(
            server.addr(),
            "GET",
            "/_keldstone/api/audit.json?action=invoice.paid&order=oldest_first",
            &[],
            b"",
        )
        .await;
        assert_eq!(action.status, 200);
        let action = action.json();
        let events = action["events"].as_array().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["id"], "evt-1");

        let actor = send(
            server.addr(),
            "GET",
            "/_keldstone/api/audit.json?actorKind=api_key&outcome=denied",
            &[],
            b"",
        )
        .await;
        assert_eq!(actor.json()["events"].as_array().unwrap().len(), 1);
        assert_eq!(actor.json()["events"][0]["id"], "evt-2");

        let time_range = send(
            server.addr(),
            "GET",
            "/_keldstone/api/audit.json?from=150&to=250",
            &[],
            b"",
        )
        .await;
        assert_eq!(time_range.json()["events"].as_array().unwrap().len(), 1);
        assert_eq!(time_range.json()["events"][0]["id"], "evt-2");

        let page = send(
            server.addr(),
            "GET",
            "/_keldstone/api/audit.json?limit=1&order=oldest_first",
            &[],
            b"",
        )
        .await;
        assert_eq!(page.status, 200);
        let page = page.json();
        assert_eq!(page["events"][0]["id"], "evt-1");
        assert_eq!(page["nextCursor"]["timestamp"], 100);
        assert_eq!(page["nextCursor"]["id"], "evt-1");
        assert_eq!(page["nextCursor"]["order"], "oldest_first");

        let next = send(
            server.addr(),
            "GET",
            "/_keldstone/api/audit.json?limit=1&order=oldest_first&afterTimestamp=100&afterId=evt-1",
            &[],
            b"",
        )
        .await;
        assert_eq!(next.status, 200);
        assert_eq!(next.json()["events"][0]["id"], "evt-2");

        let bounded = send(
            server.addr(),
            "GET",
            "/_keldstone/api/audit.json?limit=100000",
            &[],
            b"",
        )
        .await;
        assert_eq!(bounded.json()["limit"], 200);

        for (query, code) in [
            ("actorKind=wrong", "invalid_filter"),
            ("outcome=wrong", "invalid_filter"),
            ("order=sideways", "invalid_order"),
            ("afterTimestamp=1", "invalid_cursor"),
            ("from=10&to=5", "invalid_time_range"),
        ] {
            let response = send(
                server.addr(),
                "GET",
                &format!("/_keldstone/api/audit.json?{query}"),
                &[],
                b"",
            )
            .await;
            assert_eq!(response.status, 400, "{query}");
            assert_eq!(response.json()["error"]["code"], code, "{query}");
        }
        server.shutdown().await.expect("shutdown");
    }
}

#[cfg(feature = "flags")]
mod flags {
    use super::*;
    use std::sync::Arc;

    use keldstone_flags::{FlagRule, FlagRules, FlagSet, FlagStore};

    fn rules() -> FlagRules {
        FlagRules::new()
            .insert(
                "checkout",
                FlagRule::disabled()
                    .allow("user-TOP-SECRET-SUBJECT")
                    .with_rollout(25)
                    .expect("rollout"),
            )
            .insert("search", FlagRule::enabled())
    }

    #[tokio::test]
    async fn flags_view_is_metadata_only_and_mutations_are_off_by_default() {
        let store = FlagStore::from_rules(rules());
        let mut app = App::new(());
        Panel::new()
            .with_flag_store(store.clone())
            .mount(&mut app, "/_keldstone")
            .expect("mount");
        let server = TestServer::start(app).await.expect("start");
        let meta = send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"").await;
        let meta = meta.json();
        assert_eq!(meta["features"]["flags"]["configured"], true);
        assert_eq!(meta["features"]["flags"]["mutable"], false);
        assert_eq!(meta["features"]["mutations"]["enabled"], false);

        let response = send(server.addr(), "GET", "/_keldstone/api/flags.json", &[], b"").await;
        assert_eq!(response.status, 200);
        let body = response.text();
        assert!(!body.contains("TOP-SECRET-SUBJECT"), "{body}");
        let json = response.json();
        assert_eq!(json["source"], "flagStore");
        assert_eq!(json["processLocal"], true);
        assert_eq!(json["temporaryOverrides"], true);
        assert_eq!(json["mutations"]["enabled"], false);
        let flags = json["flags"].as_array().unwrap();
        assert_eq!(flags.len(), 2);
        let checkout = flags
            .iter()
            .find(|flag| flag["name"] == "checkout")
            .expect("checkout");
        assert_eq!(checkout["default"], false);
        assert_eq!(checkout["rolloutPercentage"], 25);
        assert_eq!(checkout["allowCount"], 1);
        assert_eq!(checkout["denyCount"], 0);
        assert!(checkout.get("allow").is_none());
        assert!(checkout.get("deny").is_none());

        let off = send(
            server.addr(),
            "POST",
            "/_keldstone/api/flags/override.json",
            &[("Origin", "http://127.0.0.1")],
            br#"{"name":"search","enabled":false}"#,
        )
        .await;
        assert_eq!(off.status, 404);
        assert!(store.is_enabled("search"));
        server.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn flag_set_support_is_read_only_even_with_mutations_enabled() {
        let flags = FlagSet::new().insert("checkout", true);
        let mut app = App::new(());
        Panel::new()
            .allow_mutations()
            .with_flag_set(flags)
            .mount(&mut app, "/_keldstone")
            .expect("mount");
        let server = TestServer::start(app).await.expect("start");
        let response = send(server.addr(), "GET", "/_keldstone/api/flags.json", &[], b"").await;
        assert_eq!(response.status, 200);
        let json = response.json();
        assert_eq!(json["source"], "flagSet");
        assert_eq!(json["mutations"]["enabled"], false);
        assert_eq!(json["flags"][0]["kind"], "boolean");
        let mutation = send(
            server.addr(),
            "POST",
            "/_keldstone/api/flags/override.json",
            &[
                ("Origin", "http://127.0.0.1"),
                (CSRF_HEADER, csrf_token(server.addr()).await.as_str()),
                ("Content-Type", "application/json"),
            ],
            br#"{"name":"checkout","enabled":false}"#,
        )
        .await;
        assert_eq!(mutation.status, 404);
        server.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn flag_overrides_are_temporary_process_local_and_source_preserving() {
        let path = std::env::temp_dir().join(format!(
            "keldstone-panel-flags-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let source =
            r#"{"checkout":{"default":false,"allow":["user-1"],"rollout":25},"search":true}"#;
        std::fs::write(&path, source).expect("write flags");
        let store = FlagStore::from_file(&path).expect("store");

        let mut app = App::new(());
        Panel::new()
            .allow_mutations()
            .with_flag_store(store.clone())
            .mount(&mut app, "/_keldstone")
            .expect("mount");
        let server = TestServer::start(app).await.expect("start");
        let token = csrf_token(server.addr()).await;
        let ready = [
            ("Origin", "http://127.0.0.1"),
            (CSRF_HEADER, token.as_str()),
            ("Content-Type", "application/json"),
        ];

        let no_origin = send(
            server.addr(),
            "POST",
            "/_keldstone/api/flags/override.json",
            &[
                (CSRF_HEADER, token.as_str()),
                ("Content-Type", "application/json"),
            ],
            br#"{"name":"search","enabled":false}"#,
        )
        .await;
        assert_eq!(no_origin.status, 403);
        assert_eq!(no_origin.json()["error"]["code"], "origin_rejected");

        let no_csrf = send(
            server.addr(),
            "POST",
            "/_keldstone/api/flags/override.json",
            &[
                ("Origin", "http://127.0.0.1"),
                ("Content-Type", "application/json"),
            ],
            br#"{"name":"search","enabled":false}"#,
        )
        .await;
        assert_eq!(no_csrf.status, 403);
        assert_eq!(no_csrf.json()["error"]["code"], "csrf_rejected");

        let wrong_csrf = send(
            server.addr(),
            "POST",
            "/_keldstone/api/flags/override.json",
            &[
                ("Origin", "http://127.0.0.1"),
                (CSRF_HEADER, "wrong"),
                ("Content-Type", "application/json"),
            ],
            br#"{"name":"search","enabled":false}"#,
        )
        .await;
        assert_eq!(wrong_csrf.status, 403);
        assert_eq!(wrong_csrf.json()["error"]["code"], "csrf_rejected");

        let not_json = send(
            server.addr(),
            "POST",
            "/_keldstone/api/flags/override.json",
            &[
                ("Origin", "http://127.0.0.1"),
                (CSRF_HEADER, token.as_str()),
            ],
            br#"{"name":"search","enabled":false}"#,
        )
        .await;
        assert_eq!(not_json.status, 415);
        assert_eq!(not_json.json()["error"]["code"], "unsupported_media_type");

        let unknown = send(
            server.addr(),
            "POST",
            "/_keldstone/api/flags/override.json",
            &ready,
            br#"{"name":"missing","enabled":false}"#,
        )
        .await;
        assert_eq!(unknown.status, 400);
        assert_eq!(unknown.json()["error"]["code"], "unknown_flag");

        let extra = send(
            server.addr(),
            "POST",
            "/_keldstone/api/flags/override.json",
            &ready,
            br#"{"name":"search","enabled":false,"extra":1}"#,
        )
        .await;
        assert_eq!(extra.status, 400);
        assert_eq!(extra.json()["error"]["code"], "invalid_body");

        assert!(store.is_enabled("search"));
        let accepted = send(
            server.addr(),
            "POST",
            "/_keldstone/api/flags/override.json",
            &ready,
            br#"{"name":"search","enabled":false}"#,
        )
        .await;
        assert_eq!(accepted.status, 200);
        let accepted = accepted.json();
        assert_eq!(accepted["overridden"], true);
        assert_eq!(accepted["processLocal"], true);
        assert_eq!(accepted["temporary"], true);
        assert_eq!(accepted["flag"]["default"], false);
        assert!(!store.is_enabled("search"));

        let snapshot = send(server.addr(), "GET", "/_keldstone/api/flags.json", &[], b"").await;
        let snapshot = snapshot.json();
        assert_eq!(snapshot["overrides"][0], "search");
        assert_eq!(snapshot["mutations"]["enabled"], true);

        assert_eq!(std::fs::read_to_string(&path).expect("read"), source);
        store.reload().expect("reload");
        assert!(store.is_enabled("search"));
        let after_reload = send(server.addr(), "GET", "/_keldstone/api/flags.json", &[], b"").await;
        let after_reload = after_reload.json();
        assert!(after_reload["overrides"].as_array().unwrap().is_empty());
        server.shutdown().await.expect("shutdown");
        std::fs::remove_file(&path).expect("remove flags");
    }

    #[tokio::test]
    async fn workbench_views_honor_the_panel_authorizer() {
        let store = FlagStore::from_rules(rules());
        let expected = Arc::new("secret".to_owned());
        let mut app = App::new(());
        Panel::new()
            .allow_remote()
            .authorize(move |request, _extensions| {
                request
                    .headers
                    .get("x-panel-token")
                    .and_then(|value| value.to_str().ok())
                    == Some(expected.as_str())
            })
            .with_flag_store(store)
            .mount(&mut app, "/_keldstone")
            .expect("mount");
        let server = TestServer::start(app).await.expect("start");
        let denied = send(server.addr(), "GET", "/_keldstone/api/flags.json", &[], b"").await;
        assert_eq!(denied.status, 403);
        assert!(!denied.text().contains("checkout"));
        let allowed = send(
            server.addr(),
            "GET",
            "/_keldstone/api/flags.json",
            &[("X-Panel-Token", "secret")],
            b"",
        )
        .await;
        assert_eq!(allowed.status, 200);
        assert!(allowed.text().contains("checkout"));
        server.shutdown().await.expect("shutdown");
    }
}

#[cfg(feature = "migrations")]
mod migrations {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use keldstone_sqlx::{MigrationReport, MigrationState, MigrationStatus};

    fn sample_report(state: MigrationState, verified: bool) -> MigrationReport {
        MigrationReport {
            migrations: vec![MigrationStatus {
                version: 1,
                description: "create users".to_owned(),
                state,
                down_available: true,
                checksum_ok: Some(verified),
            }],
            pending: if state == MigrationState::Pending {
                vec![1]
            } else {
                Vec::new()
            },
            dirty: (state == MigrationState::Dirty).then_some(1),
            verified,
        }
    }

    #[tokio::test]
    async fn migrations_view_renders_reports_without_applying_or_leaking_errors() {
        let mut app = App::new(());
        Panel::new().mount(&mut app, "/_keldstone").expect("mount");
        let server = TestServer::start(app).await.expect("start");
        assert_eq!(
            send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"")
                .await
                .json()["features"]["migrations"]["configured"],
            false
        );
        assert_eq!(
            send(
                server.addr(),
                "GET",
                "/_keldstone/api/migrations.json",
                &[],
                b""
            )
            .await
            .status,
            404
        );
        server.shutdown().await.expect("shutdown");

        let calls = Arc::new(AtomicUsize::new(0));
        let report = Arc::new(Mutex::new(Some(sample_report(
            MigrationState::Pending,
            false,
        ))));
        let provider = {
            let calls = Arc::clone(&calls);
            let report = Arc::clone(&report);
            move || {
                calls.fetch_add(1, Ordering::SeqCst);
                let current = report.lock().expect("report lock").clone();
                async move {
                    match current {
                        Some(report) => Ok(report),
                        None => Err("TOP-SECRET-DATABASE-PATH".to_owned()),
                    }
                }
            }
        };
        let mut app = App::new(());
        Panel::new()
            .with_migration_status_provider(provider)
            .mount(&mut app, "/_keldstone")
            .expect("mount");
        let server = TestServer::start(app).await.expect("start");

        let meta = send(server.addr(), "GET", "/_keldstone/api/meta.json", &[], b"").await;
        assert_eq!(meta.json()["features"]["migrations"]["configured"], true);
        let response = send(
            server.addr(),
            "GET",
            "/_keldstone/api/migrations.json",
            &[],
            b"",
        )
        .await;
        assert_eq!(response.status, 200);
        let json = response.json();
        assert_eq!(json["enabled"], true);
        assert_eq!(json["verified"], false);
        assert_eq!(json["upToDate"], false);
        assert_eq!(json["pending"][0], 1);
        assert_eq!(json["migrations"][0]["state"], "pending");
        assert_eq!(json["migrations"][0]["version"], 1);
        assert_eq!(json["migrations"][0]["description"], "create users");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        *report.lock().expect("report lock") = Some(sample_report(MigrationState::Applied, true));
        let clean = send(
            server.addr(),
            "GET",
            "/_keldstone/api/migrations.json",
            &[],
            b"",
        )
        .await;
        assert_eq!(clean.json()["verified"], true);
        assert_eq!(clean.json()["upToDate"], true);
        assert_eq!(clean.json()["migrations"][0]["state"], "applied");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        *report.lock().expect("report lock") = None;
        let failed = send(
            server.addr(),
            "GET",
            "/_keldstone/api/migrations.json",
            &[],
            b"",
        )
        .await;
        assert_eq!(failed.status, 500);
        assert_eq!(failed.json()["error"]["code"], "migration_provider_failed");
        assert!(!failed.text().contains("TOP-SECRET"));
        server.shutdown().await.expect("shutdown");
    }
}
