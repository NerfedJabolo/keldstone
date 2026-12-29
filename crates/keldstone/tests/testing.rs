#![cfg(feature = "testing")]

use std::time::Duration;

use bytes::Bytes;
use futures_util::stream;
use http::{HeaderName, HeaderValue, StatusCode};
use keldstone::testing::{TestClientError, TestServer};
use keldstone::{
    App, Ctx, Input, Json, JsonSchema, Middleware, NextHttp, NoContent, RequestContext,
    RequestIdConfig, Response, ResponseBody, ResponseFuture,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct TestMarker;

impl<S> Middleware<S> for TestMarker
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let mut response = next.run(ctx).await;
            response.headers_mut().append(
                HeaderName::from_static("x-test-middleware"),
                HeaderValue::from_static("applied"),
            );
            response
        })
    }
}

#[derive(Input, Serialize, JsonSchema)]
struct EchoQuery {
    #[input(query)]
    name: String,
    #[input(header = "x-test")]
    test: Option<String>,
}

async fn echo(ctx: Ctx<EchoQuery, ()>) -> Json<EchoQuery> {
    Json(ctx.input)
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Greeting {
    name: String,
}

#[derive(Input)]
struct GreetingInput {
    #[input(body)]
    greeting: Greeting,
}

async fn greet(ctx: Ctx<GreetingInput, ()>) -> Json<Greeting> {
    Json(Greeting {
        name: format!("hi {}", ctx.greeting.name),
    })
}

async fn stream_handler(_ctx: Ctx<(), ()>) -> Response {
    Response::new(
        StatusCode::OK,
        ResponseBody::stream(stream::iter([
            Ok::<Bytes, std::io::Error>(Bytes::from_static(b"hello ")),
            Ok(Bytes::from_static(b"world")),
        ])),
    )
}

async fn panic_handler(_ctx: Ctx<(), ()>) -> NoContent {
    panic!("test panic");
}

async fn slow_handler(_ctx: Ctx<(), ()>) -> NoContent {
    tokio::time::sleep(Duration::from_millis(50)).await;
    NoContent
}

#[tokio::test]
async fn test_client_runs_the_full_pipeline_and_collects_streams() {
    let mut app = App::new(())
        .with_request_id(RequestIdConfig::new())
        .layer(TestMarker);
    app.get("/echo").input::<EchoQuery>().handle(echo).unwrap();
    app.post("/greet")
        .input::<GreetingInput>()
        .handle(greet)
        .unwrap();
    app.get("/stream")
        .input::<()>()
        .handle(stream_handler)
        .unwrap();
    app.get("/panic")
        .input::<()>()
        .handle(panic_handler)
        .unwrap();
    let client = app.test_client();

    let response = client
        .get("/echo?name=world")
        .header("X-Test", "yes")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .header("x-test-middleware")
            .and_then(|value| value.to_str().ok()),
        Some("applied")
    );
    assert!(response.header("x-request-id").is_some());
    let body: serde_json::Value = response.json().unwrap();
    assert_eq!(body["name"], "world");
    assert_eq!(body["test"], "yes");

    let response = client
        .post("/greet")
        .json(&serde_json::json!({"name": "Ada"}))
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .header("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    let body: Greeting = response.json().unwrap();
    assert_eq!(body.name, "hi Ada");

    let response = client.get("/stream").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().unwrap(), "hello world");
    assert_eq!(response.body(), b"hello world");

    let response = client.get("/panic").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let error = client.get("not-a-path").send().await.unwrap_err();
    assert!(matches!(error, TestClientError::Request(_)));
}

#[tokio::test]
async fn test_client_observes_handler_timeouts() {
    let mut app = App::new(()).with_handler_timeout(Duration::from_millis(10));
    app.get("/slow").input::<()>().handle(slow_handler).unwrap();
    let response = app.test_client().get("/slow").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
}

#[tokio::test]
async fn test_server_binds_starts_and_shuts_down() {
    let mut app = App::new(());
    async fn hello(_ctx: Ctx<(), ()>) -> keldstone::Text<&'static str> {
        keldstone::Text("ok")
    }
    app.get("/").input::<()>().handle(hello).unwrap();
    let server = TestServer::start(app).await.unwrap();
    assert_eq!(server.addr().ip().to_string(), "127.0.0.1");
    assert!(server.base_url().starts_with("http://127.0.0.1:"));

    let mut stream = TcpStream::connect(server.addr()).await.unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let response = String::from_utf8_lossy(&raw);
    assert!(response.starts_with("HTTP/1.1 200"));
    assert!(response.ends_with("ok"));

    server.shutdown().await.unwrap();
}
