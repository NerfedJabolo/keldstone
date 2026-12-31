#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[allow(unused_imports)]
use support::TestServer;

use keldstone::{App, Created, Ctx, Input, Json, JsonSchema, NoContent};

mod support;

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nested {
    value: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Thing {
    id: u32,
    nested: Nested,
}

#[derive(Input)]
struct GetThing {
    #[input(path, min = 1, max = 10)]
    id: u32,
    #[input(query, min_len = 2, max_len = 5)]
    q: String,
    #[input(query, in = ["fast", "slow"])]
    mode: String,
    #[input(header = "x-request-id", min_len = 2)]
    request_id: String,
    #[input(cookie = "sid", min_len = 2)]
    sid: String,
}

#[derive(Input)]
struct CreateThing {
    #[input(body)]
    draft: Thing,
}

async fn get_thing(_ctx: Ctx<GetThing, ()>) -> Json<Thing> {
    Json(Thing {
        id: 1,
        nested: Nested {
            value: "nested".to_owned(),
        },
    })
}

async fn create_thing(_ctx: Ctx<CreateThing, ()>) -> Created<Thing> {
    Created(Thing {
        id: 2,
        nested: Nested {
            value: "created".to_owned(),
        },
    })
}

async fn group_ping(_ctx: Ctx<(), ()>) -> NoContent {
    NoContent
}

fn build_app() -> App<()> {
    let mut app = App::new(());
    app.get("/things/{id}")
        .input::<GetThing>()
        .operation_id("getThing")
        .name("get_thing")
        .summary("Get one thing")
        .description("Returns a thing with nested data.")
        .tags(["things", "read"])
        .handle(get_thing)
        .unwrap();
    app.post("/things")
        .input::<CreateThing>()
        .operation_id("createThing")
        .tag("things")
        .handle(create_thing)
        .unwrap();
    app
}

#[test]
fn manifest_v2_exports_constraints_headers_cookies_and_route_metadata() {
    let app = build_app();
    let metadata = app
        .route_metadata()
        .iter()
        .find(|metadata| metadata.name() == Some("get_thing"))
        .unwrap();
    assert_eq!(metadata.summary(), Some("Get one thing"));
    assert_eq!(
        metadata.description(),
        Some("Returns a thing with nested data.")
    );
    assert_eq!(metadata.tags(), &["things".to_owned(), "read".to_owned()]);

    let v1 = app.contract_manifest().unwrap();
    assert_eq!(v1.version, 1);
    let v1_json = serde_json::to_value(&v1).unwrap();
    let v1_route = v1_json["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|route| route["path"] == "/things/{id}" && route["method"] == "GET")
        .unwrap();
    assert!(v1_route["input"].get("headers").is_none());
    assert!(v1_route["input"].get("cookies").is_none());

    let v2 = app.contract_manifest_v2().unwrap();
    assert_eq!(v2.version, keldstone::MANIFEST_VERSION_V2);
    let json = serde_json::to_value(&v2).unwrap();
    assert_eq!(json["version"], 2);
    let route = json["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|route| route["path"] == "/things/{id}" && route["method"] == "GET")
        .unwrap();
    assert_eq!(route["summary"], "Get one thing");
    assert_eq!(route["description"], "Returns a thing with nested data.");
    assert_eq!(route["tags"], json!(["things", "read"]));

    let id = &route["input"]["path"][0];
    assert_eq!(id["constraints"][0]["kind"], "minimum");
    assert_eq!(id["constraints"][0]["value"], 1);
    assert_eq!(id["constraints"][1]["kind"], "maximum");
    assert_eq!(id["constraints"][1]["value"], 10);

    let q = route["input"]["query"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["name"] == "q")
        .unwrap();
    assert_eq!(q["constraints"][0]["kind"], "min_length");
    assert_eq!(q["constraints"][0]["value"], 2);
    let mode = route["input"]["query"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["name"] == "mode")
        .unwrap();
    assert_eq!(mode["constraints"][0]["kind"], "in");
    assert_eq!(mode["constraints"][0]["values"], json!(["fast", "slow"]));

    let header = &route["input"]["headers"][0];
    assert_eq!(header["name"], "x-request-id");
    assert_eq!(header["constraints"][0]["kind"], "min_length");
    assert_eq!(header["constraints"][0]["value"], 2);
    let cookie = &route["input"]["cookies"][0];
    assert_eq!(cookie["name"], "sid");
    assert_eq!(cookie["constraints"][0]["kind"], "min_length");
    assert_eq!(cookie["constraints"][0]["value"], 2);

    let pretty = app.contract_manifest_v2_json().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&pretty).unwrap(), json);
}

#[test]
fn group_tags_are_inherited_by_routes() {
    let mut app = App::new(());
    app.group("/v1", |group| {
        group.tag("v1");
        group.tags(["admin", "internal"]);
        group.get("/ping").input::<()>().handle(group_ping)?;
        Ok(())
    })
    .unwrap();
    let metadata = app
        .route_metadata()
        .iter()
        .find(|metadata| metadata.template() == "/v1/ping")
        .unwrap();
    assert_eq!(
        metadata.tags(),
        &["v1".to_owned(), "admin".to_owned(), "internal".to_owned()]
    );
    #[cfg(feature = "openapi")]
    {
        let api = app.openapi().unwrap();
        assert_eq!(
            api.document()["paths"]["/v1/ping"]["get"]["tags"],
            json!(["v1", "admin", "internal"])
        );
    }
}

#[cfg(feature = "openapi")]
mod openapi_tests {
    use super::*;
    use keldstone::{OpenApiDocs, OpenApiInfo, OpenApiUi};

    #[cfg(feature = "auth")]
    use keldstone::auth::{ApiKey, BasicCredentials, BearerToken};

    #[cfg(feature = "auth")]
    #[derive(Input)]
    struct BearerApiKeyInput {
        #[input(header = "authorization")]
        bearer: BearerToken,
        #[input(header = "x-api-key")]
        api_key: ApiKey,
    }

    #[cfg(feature = "auth")]
    #[derive(Input)]
    struct BasicInput {
        #[input(header = "authorization")]
        credentials: BasicCredentials,
    }

    #[cfg(feature = "auth")]
    async fn secured_bearer(_ctx: Ctx<BearerApiKeyInput, ()>) -> Json<Thing> {
        Json(Thing {
            id: 1,
            nested: Nested {
                value: "secured".to_owned(),
            },
        })
    }

    #[cfg(feature = "auth")]
    async fn secured_basic(_ctx: Ctx<BasicInput, ()>) -> Json<Thing> {
        Json(Thing {
            id: 2,
            nested: Nested {
                value: "secured".to_owned(),
            },
        })
    }

    #[test]
    fn openapi_export_contains_parameters_constraints_and_components() {
        let app = build_app();
        let api = app
            .openapi_with(OpenApiInfo::new("Things API", "2.0.0").description("Test API"))
            .unwrap();
        let doc = api.document();
        assert_eq!(doc["openapi"], "3.1.0");
        assert_eq!(doc["info"]["title"], "Things API");
        assert_eq!(doc["info"]["version"], "2.0.0");
        assert_eq!(doc["info"]["description"], "Test API");

        let get = &doc["paths"]["/things/{id}"]["get"];
        assert_eq!(get["operationId"], "getThing");
        assert_eq!(get["summary"], "Get one thing");
        assert_eq!(get["tags"], json!(["things", "read"]));
        assert_eq!(get["parameters"].as_array().unwrap().len(), 5);

        let path = find_parameter(get, "id", "path");
        assert_eq!(path["required"], true);
        assert_eq!(path["schema"]["minimum"], 1);
        assert_eq!(path["schema"]["maximum"], 10);
        let q = find_parameter(get, "q", "query");
        assert_eq!(q["required"], true);
        assert_eq!(q["schema"]["minLength"], 2);
        assert_eq!(q["schema"]["maxLength"], 5);
        let mode = find_parameter(get, "mode", "query");
        assert_eq!(mode["schema"]["enum"], json!(["fast", "slow"]));
        let header = find_parameter(get, "x-request-id", "header");
        assert_eq!(header["required"], true);
        assert_eq!(header["schema"]["minLength"], 2);
        let cookie = find_parameter(get, "sid", "cookie");
        assert_eq!(cookie["required"], true);
        assert_eq!(cookie["schema"]["minLength"], 2);

        let post = &doc["paths"]["/things"]["post"];
        assert_eq!(
            post["requestBody"]["content"]["application/json"]["schema"]["type"],
            "object"
        );
        assert!(post["responses"].get("201").is_some());
        assert!(post["responses"].get("400").is_some());
        assert!(post["responses"].get("default").is_some());
        assert_eq!(
            doc["paths"]["/things/{id}"]["get"]["responses"]["200"]["content"]["application/json"]
                ["schema"]["type"],
            "object"
        );
        assert!(doc["components"]["schemas"]["ProblemDetails"].is_object());
        assert!(
            doc["components"]["schemas"]
                .as_object()
                .unwrap()
                .keys()
                .any(|name| name.ends_with("_Nested"))
        );
        let serialized = api.to_json_pretty();
        assert!(!serialized.contains("\"$defs\""));
        assert!(!serialized.contains("\"$schema\""));
        assert_eq!(
            serde_json::from_str::<Value>(&app.openapi_json().unwrap()).unwrap(),
            *app.openapi().unwrap().document()
        );
    }

    #[cfg(feature = "auth")]
    #[test]
    fn openapi_infers_auth_extractor_security_schemes() {
        let mut app = App::new(());
        app.get("/secured")
            .input::<BearerApiKeyInput>()
            .handle(secured_bearer)
            .unwrap();
        app.get("/basic")
            .input::<BasicInput>()
            .handle(secured_basic)
            .unwrap();
        let api = app.openapi().unwrap();
        let doc = api.document();
        let schemes = &doc["components"]["securitySchemes"];
        assert_eq!(schemes["bearerAuth"]["type"], "http");
        assert_eq!(schemes["bearerAuth"]["scheme"], "bearer");
        assert_eq!(schemes["basicAuth"]["type"], "http");
        assert_eq!(schemes["basicAuth"]["scheme"], "basic");
        assert_eq!(schemes["apiKey_header_x-api-key"]["type"], "apiKey");
        assert_eq!(schemes["apiKey_header_x-api-key"]["in"], "header");
        assert_eq!(schemes["apiKey_header_x-api-key"]["name"], "x-api-key");

        let secured = &doc["paths"]["/secured"]["get"]["security"];
        assert_eq!(
            secured,
            &json!([{"bearerAuth": [], "apiKey_header_x-api-key": []}])
        );
        let basic = &doc["paths"]["/basic"]["get"]["security"];
        assert_eq!(basic, &json!([{"basicAuth": []}]));
    }

    #[tokio::test]
    async fn openapi_json_and_docs_handlers_serve_generated_content() {
        let mut app = build_app();
        let api = app.openapi().unwrap();
        app.get("/openapi.json").handle_raw(api.clone()).unwrap();
        app.get("/docs")
            .handle_raw(OpenApiDocs::new("/openapi.json"))
            .unwrap();
        let server = TestServer::start(app).await;

        let response = support::send(server.addr, "GET", "/openapi.json", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some("application/json"));
        assert_eq!(response.header("cache-control"), Some("no-store"));
        assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
        let document: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(document["info"]["title"], "Keldstone API");
        assert!(document["paths"]["/things/{id}"]["get"].is_object());

        let response = support::send(server.addr, "GET", "/docs", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(
            response.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(response.header("cache-control"), Some("no-store"));
        assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
        let html = String::from_utf8(response.body).unwrap();
        assert!(html.contains("const specUrl = \"/openapi.json\";"));
        assert!(html.contains("fetch(specUrl)"));
        assert!(html.contains("Parameters"));

        server.stop().await;
    }

    #[tokio::test]
    async fn openapi_docs_presets_support_custom_assets_and_escape_urls() {
        let mut app = build_app();
        app.get("/scalar")
            .handle_raw(OpenApiDocs::scalar("/openapi.json"))
            .unwrap();
        app.get("/redoc")
            .handle_raw(OpenApiDocs::redoc("/openapi.json"))
            .unwrap();
        app.get("/swagger")
            .handle_raw(OpenApiDocs::swagger_ui("/openapi.json"))
            .unwrap();
        app.get("/custom")
            .handle_raw(OpenApiDocs::with_ui(
                "/openapi.json",
                OpenApiUi::swagger_ui_with_assets(
                    "https://assets.example/swagger.css",
                    "https://assets.example/swagger.js",
                ),
            ))
            .unwrap();
        app.get("/escaped")
            .handle_raw(OpenApiDocs::swagger_ui("/spec?x=</script>"))
            .unwrap();
        app.get("/hardened")
            .handle_raw(
                OpenApiDocs::swagger_ui_with_assets(
                    "/openapi.json",
                    "https://assets.example/swagger.css",
                    "https://assets.example/swagger.js",
                )
                .style_integrity("sha384-style")
                .script_integrity("sha384-script")
                .nonce("nonce-123"),
            )
            .unwrap();
        app.get("/hardened-self")
            .handle_raw(OpenApiDocs::new("/openapi.json").nonce("nonce-456"))
            .unwrap();
        let server = TestServer::start(app).await;

        let response = support::send(server.addr, "GET", "/scalar", &[], b"").await;
        let html = String::from_utf8(response.body).unwrap();
        assert!(html.contains("id=\"api-reference\" data-url=\"/openapi.json\""));
        assert!(html.contains("src=\"https://cdn.jsdelivr.net/npm/@scalar/api-reference\""));

        let response = support::send(server.addr, "GET", "/redoc", &[], b"").await;
        let html = String::from_utf8(response.body).unwrap();
        assert!(html.contains("<redoc spec-url=\"/openapi.json\"></redoc>"));
        assert!(html.contains("redoc@2/bundles/redoc.standalone.js"));

        let response = support::send(server.addr, "GET", "/swagger", &[], b"").await;
        let html = String::from_utf8(response.body).unwrap();
        assert!(html.contains("swagger-ui-dist@5/swagger-ui.css"));
        assert!(html.contains("swagger-ui-dist@5/swagger-ui-bundle.js"));
        assert!(html.contains("SwaggerUIBundle({ url: \"/openapi.json\""));

        let response = support::send(server.addr, "GET", "/custom", &[], b"").await;
        let html = String::from_utf8(response.body).unwrap();
        assert!(html.contains("https://assets.example/swagger.css"));
        assert!(html.contains("https://assets.example/swagger.js"));

        let response = support::send(server.addr, "GET", "/escaped", &[], b"").await;
        let html = String::from_utf8(response.body).unwrap();
        assert!(html.contains("url: \"/spec?x=\\u003c/script>\""));

        let response = support::send(server.addr, "GET", "/hardened", &[], b"").await;
        let html = String::from_utf8(response.body).unwrap();
        assert!(html.contains(
            "href=\"https://assets.example/swagger.css\" integrity=\"sha384-style\" crossorigin=\"anonymous\""
        ));
        assert!(html.contains(
            "src=\"https://assets.example/swagger.js\" integrity=\"sha384-script\" crossorigin=\"anonymous\" nonce=\"nonce-123\""
        ));
        assert!(html.contains("<script nonce=\"nonce-123\">window.ui = SwaggerUIBundle"));

        let response = support::send(server.addr, "GET", "/hardened-self", &[], b"").await;
        let html = String::from_utf8(response.body).unwrap();
        assert!(html.contains("<style nonce=\"nonce-456\">"));
        assert!(html.contains("<script nonce=\"nonce-456\">"));
        server.stop().await;
    }

    fn find_parameter<'a>(operation: &'a Value, name: &str, location: &str) -> &'a Value {
        operation["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|parameter| {
                parameter["name"].as_str() == Some(name)
                    && parameter["in"].as_str() == Some(location)
            })
            .unwrap()
    }
}

#[cfg(feature = "metrics")]
mod metrics_tests {
    use super::*;
    use http::StatusCode;
    use keldstone::{Metrics, RawCtx, Response};

    async fn ok(_ctx: RawCtx<()>) -> Response {
        Response::full(StatusCode::NO_CONTENT, Vec::new())
    }

    #[tokio::test]
    async fn metrics_use_route_templates_and_export_prometheus_text() {
        let metrics = Metrics::new();
        let mut app = App::new(()).with_metrics(metrics.clone());
        app.get("/users/{id}").handle_raw(ok).unwrap();
        app.get("/metrics").handle_raw(metrics.clone()).unwrap();
        let server = TestServer::start(app).await;

        assert_eq!(
            support::send(server.addr, "GET", "/users/42", &[], b"")
                .await
                .status,
            204
        );
        assert_eq!(
            support::send(server.addr, "POST", "/users/42", &[], b"")
                .await
                .status,
            405
        );
        assert_eq!(
            support::send(server.addr, "GET", "/missing", &[], b"")
                .await
                .status,
            404
        );

        let response = support::send(server.addr, "GET", "/metrics", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(
            response.header("content-type"),
            Some("text/plain; version=0.0.4; charset=utf-8")
        );
        assert_eq!(response.header("cache-control"), Some("no-store"));
        assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
        let text = String::from_utf8(response.body).unwrap();
        assert!(text.contains(
            "keldstone_http_requests_total{method=\"GET\",route=\"/users/{id}\",status=\"204\"} 1"
        ));
        assert!(text.contains(
            "keldstone_http_requests_total{method=\"POST\",route=\"<method-not-allowed>\",status=\"405\"} 1"
        ));
        assert!(text.contains(
            "keldstone_http_requests_total{method=\"GET\",route=\"<not-found>\",status=\"404\"} 1"
        ));
        assert!(text.contains(
            "keldstone_http_request_duration_seconds_count{method=\"GET\",route=\"/users/{id}\"} 1"
        ));
        assert!(!text.contains("/users/42"));
        server.stop().await;
    }
}

#[cfg(feature = "health")]
mod health_tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use keldstone::Health;

    #[tokio::test]
    async fn liveness_and_readiness_report_check_state() {
        let ready = Arc::new(AtomicBool::new(true));
        let check_ready = ready.clone();
        let health = Health::new().check("database", move || check_ready.load(Ordering::Relaxed));
        let mut app = App::new(());
        app.serve_liveness("/health/live").unwrap();
        app.serve_readiness("/health/ready", health).unwrap();
        let server = TestServer::start(app).await;

        let response = support::send(server.addr, "GET", "/health/live", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("cache-control"), Some("no-store"));
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body, json!({"status": "ok"}));

        let response = support::send(server.addr, "GET", "/health/ready", &[], b"").await;
        assert_eq!(response.status, 200);
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body["status"], "ok");
        assert_eq!(body["checks"]["database"], true);

        ready.store(false, Ordering::Relaxed);
        let response = support::send(server.addr, "GET", "/health/ready", &[], b"").await;
        assert_eq!(response.status, 503);
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body["status"], "unavailable");
        assert_eq!(body["checks"]["database"], false);
        server.stop().await;
    }
}
