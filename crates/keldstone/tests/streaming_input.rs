#![cfg(feature = "streaming-input")]

use keldstone::{
    App, Ctx, Input, Json, JsonSchema, Middleware, NdjsonStream, NextHttp, ProblemDetails,
    RequestContext, Response, ResponseFuture, ServerConfig, StreamingBodyError,
};
use serde::{Deserialize, Serialize};
use support::{TestServer, send};

mod support;

#[derive(Input)]
struct IngestInput {
    #[input(query)]
    source: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct Event {
    n: u32,
}

#[derive(Serialize, JsonSchema)]
struct Summary {
    count: u32,
    total: u32,
    source: Option<String>,
}

async fn ingest(
    ctx: Ctx<IngestInput, ()>,
    mut body: NdjsonStream<Event>,
) -> Result<Json<Summary>, StreamingBodyError> {
    let mut count = 0;
    let mut total = 0;
    while let Some(event) = body.next().await? {
        count += 1;
        total += event.n;
    }
    Ok(Json(Summary {
        count,
        total,
        source: ctx.source.clone(),
    }))
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.post("/ingest")
        .name("ingest")
        .tag("events")
        .input::<IngestInput>()
        .ndjson_body::<Event>()
        .max_line_bytes(1024)
        .handle(ingest)
        .unwrap();
    app
}

struct Reject;

impl Middleware<()> for Reject {
    fn call<'a>(
        &'a self,
        _ctx: RequestContext<'a, ()>,
        _next: NextHttp<'a, ()>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            Response::full(
                keldstone::http::StatusCode::UNAUTHORIZED,
                b"blocked".to_vec(),
            )
        })
    }
}

#[tokio::test]
async fn ndjson_streaming_request_parses_events_and_preserves_query_input() {
    let app = app();
    let manifest = app.contract_manifest_v5().expect("manifest");
    assert_eq!(manifest.version, 5);
    let route = &manifest.routes[0];
    assert_eq!(route.kind, keldstone::RouteTransport::Http);
    assert!(route.contract.request_stream.is_some());
    assert!(route.contract.input.body.is_none());
    assert!(app.contract_manifest_v4().unwrap().routes.is_empty());

    let json: serde_json::Value =
        serde_json::from_str(&app.contract_manifest_v5_json().expect("manifest json"))
            .expect("manifest value");
    let route = &json["routes"][0];
    assert_eq!(route["kind"], "http");
    assert_eq!(route["requestStream"]["name"], "body");
    assert_eq!(route["requestStream"]["format"], "ndjson");
    assert!(route["requestStream"]["schema"].is_object());
    assert!(route.get("websocket").is_none());

    let server =
        TestServer::start_with_config(app, ServerConfig::default().with_streaming_request_bodies())
            .await;
    let response = send(
        server.addr,
        "POST",
        "/ingest?source=cli",
        &[("Content-Type", "application/x-ndjson")],
        b"{\"n\":1}\r\n\n{\"n\":2}\n{\"n\":3}",
    )
    .await;
    assert_eq!(response.status, 200);
    let value: serde_json::Value = serde_json::from_slice(&response.body).expect("json");
    assert_eq!(value["count"], 3);
    assert_eq!(value["total"], 6);
    assert_eq!(value["source"], "cli");
    server.stop().await;
}

#[tokio::test]
async fn ndjson_route_middleware_short_circuits_before_streaming() {
    let mut app = App::new(());
    app.post("/ingest")
        .input::<IngestInput>()
        .middleware(Reject)
        .ndjson_body::<Event>()
        .handle(ingest)
        .unwrap();
    let server =
        TestServer::start_with_config(app, ServerConfig::default().with_streaming_request_bodies())
            .await;
    let response = send(
        server.addr,
        "POST",
        "/ingest",
        &[("Content-Type", "application/x-ndjson")],
        b"{\"n\":1}\n",
    )
    .await;
    assert_eq!(response.status, 401);
    server.stop().await;
}

#[tokio::test]
async fn ndjson_streaming_requires_server_opt_in_content_type_and_valid_json() {
    let server = TestServer::start(app()).await;
    let response = send(
        server.addr,
        "POST",
        "/ingest",
        &[("Content-Type", "application/x-ndjson")],
        b"{\"n\":1}\n",
    )
    .await;
    assert_eq!(response.status, 500);
    server.stop().await;

    let app = app();
    let server =
        TestServer::start_with_config(app, ServerConfig::default().with_streaming_request_bodies())
            .await;
    let response = send(server.addr, "POST", "/ingest", &[], b"{\"n\":1}\n").await;
    assert_eq!(response.status, 415);
    let response = send(
        server.addr,
        "POST",
        "/ingest",
        &[("Content-Type", "application/x-ndjson")],
        b"{\"n\":1}\nnot-json\n",
    )
    .await;
    assert_eq!(response.status, 400);
    let response = send(
        server.addr,
        "POST",
        "/ingest",
        &[("Content-Type", "application/x-ndjson")],
        b"{\"n\":1}\n{\"n\":2}\n",
    )
    .await;
    assert_eq!(response.status, 200);
    server.stop().await;
}

#[tokio::test]
async fn ndjson_line_limit_is_enforced() {
    let mut app = App::new(());
    app.post("/limited")
        .input::<IngestInput>()
        .ndjson_body::<Event>()
        .max_line_bytes(8)
        .handle(ingest)
        .unwrap();
    let server =
        TestServer::start_with_config(app, ServerConfig::default().with_streaming_request_bodies())
            .await;
    let response = send(
        server.addr,
        "POST",
        "/limited",
        &[("Content-Type", "application/x-ndjson")],
        b"{\"n\":123456789}\n",
    )
    .await;
    assert_eq!(response.status, 413);
    server.stop().await;
}

#[cfg(feature = "openapi")]
#[test]
fn openapi_describes_streaming_request_bodies() {
    let app = app();
    let api = app.openapi().expect("openapi");
    let request_body = &api.document()["paths"]["/ingest"]["post"]["requestBody"];
    assert!(request_body["content"]["application/x-ndjson"]["schema"].is_object());
    assert_eq!(request_body["x-keldstone-stream"]["kind"], "ndjson");
}

#[tokio::test]
async fn streaming_route_guards_run_before_the_body_is_consumed() {
    async fn deny(_ctx: Ctx<IngestInput, ()>) -> Result<Ctx<IngestInput, ()>, ProblemDetails> {
        Err(ProblemDetails::new(
            http::StatusCode::UNAUTHORIZED,
            "Unauthorized",
        ))
    }

    let mut app = App::new(());
    app.post("/guarded")
        .input::<IngestInput>()
        .ndjson_body::<Event>()
        .guard(deny)
        .handle(ingest)
        .unwrap();
    let server =
        TestServer::start_with_config(app, ServerConfig::default().with_streaming_request_bodies())
            .await;
    let response = send(
        server.addr,
        "POST",
        "/guarded",
        &[("Content-Type", "application/x-ndjson")],
        b"{\"n\":1}\n",
    )
    .await;
    assert_eq!(response.status, 401);
    server.stop().await;
}
