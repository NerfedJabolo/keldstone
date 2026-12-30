#![cfg(feature = "testing")]

use std::time::Duration;

use bytes::Bytes;
use futures_util::stream;
use http::{HeaderName, HeaderValue, StatusCode};
use keldstone::testing::{TestClientError, TestServer};
use keldstone::{
    App, Ctx, CtxParts, Input, Json, JsonSchema, Middleware, NextHttp, NoContent, ProblemDetails,
    RequestContext, RequestIdConfig, Response, ResponseBody, ResponseFuture,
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

async fn duplicate_headers(_ctx: Ctx<(), ()>) -> Response {
    let mut response = Response::full(StatusCode::OK, "ok");
    response.headers_mut().append(
        HeaderName::from_static("x-duplicate"),
        HeaderValue::from_static("one"),
    );
    response.headers_mut().append(
        HeaderName::from_static("x-duplicate"),
        HeaderValue::from_static("two"),
    );
    response.headers_mut().append(
        HeaderName::from_static("x-mixed-case"),
        HeaderValue::from_static("Value"),
    );
    response
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RequestMarker(&'static str);

async fn install_marker(mut ctx: Ctx<(), ()>) -> Result<Ctx<(), ()>, ProblemDetails> {
    ctx.extensions_mut().insert(RequestMarker("installed"));
    Ok(ctx)
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct MarkerView {
    marker: String,
    cloned: String,
}

async fn read_marker(ctx: Ctx<(), ()>) -> Result<Json<MarkerView>, ProblemDetails> {
    let marker = ctx.require_ext::<RequestMarker>()?;
    let cloned = ctx.require_ext_cloned::<RequestMarker>()?;
    Ok(Json(MarkerView {
        marker: marker.0.to_owned(),
        cloned: cloned.0.to_owned(),
    }))
}

async fn custom_missing_marker(ctx: Ctx<(), ()>) -> Result<Json<MarkerView>, ProblemDetails> {
    let marker =
        ctx.require_ext_or::<RequestMarker>(StatusCode::UNAUTHORIZED, "sign in required")?;
    Ok(Json(MarkerView {
        marker: marker.0.to_owned(),
        cloned: marker.0.to_owned(),
    }))
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct PartsView {
    state: u32,
    method: String,
    version_ok: bool,
    peer_absent: bool,
    extensions_empty: bool,
    raw_absent: bool,
}

async fn split_parts(ctx: Ctx<(), u32>) -> Json<PartsView> {
    let CtxParts {
        input: (),
        state,
        method,
        version,
        peer_addr,
        extensions,
        raw_request,
    } = ctx.into_parts();
    Json(PartsView {
        state: *state,
        method: method.to_string(),
        version_ok: version == keldstone::Version::Http11,
        peer_absent: peer_addr.is_none(),
        extensions_empty: extensions.is_empty(),
        raw_absent: raw_request.is_none(),
    })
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

#[tokio::test]
async fn test_response_header_string_and_duplicate_accessors() {
    let mut app = App::new(());
    app.get("/headers")
        .input::<()>()
        .handle(duplicate_headers)
        .unwrap();
    let response = app.test_client().get("/headers").send().await.unwrap();

    assert_eq!(response.header_str("X-Duplicate"), Some("one"));
    assert_eq!(response.header_str("x-mixed-case"), Some("Value"));
    assert_eq!(response.header_str("x-missing"), None);
    assert_eq!(response.header_values("X-DUPLICATE").len(), 2);
    assert_eq!(response.header_strs("x-duplicate"), ["one", "two"]);
    let raw_values: Vec<&str> = response
        .header_values("x-duplicate")
        .iter()
        .map(|value| value.to_str().unwrap())
        .collect();
    assert_eq!(raw_values, ["one", "two"]);
}

#[tokio::test]
async fn ctx_extension_helpers_work_in_guards_and_handlers() {
    let mut app = App::new(());
    app.get("/marker")
        .input::<()>()
        .guard(install_marker)
        .handle(read_marker)
        .unwrap();
    app.get("/marker-missing")
        .input::<()>()
        .handle(read_marker)
        .unwrap();
    app.get("/marker-custom")
        .input::<()>()
        .handle(custom_missing_marker)
        .unwrap();
    let client = app.test_client();

    let response = client.get("/marker").send().await.unwrap();
    response.assert_status(StatusCode::OK);
    let view: MarkerView = response.json().unwrap();
    assert_eq!(view.marker, "installed");
    assert_eq!(view.cloned, "installed");

    let response = client.get("/marker-missing").send().await.unwrap();
    let problem = response.assert_problem(StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(problem.title(), "Internal Server Error");
    assert_eq!(
        problem.detail(),
        Some("a required request extension is missing")
    );

    let response = client.get("/marker-custom").send().await.unwrap();
    let problem = response.assert_problem(StatusCode::UNAUTHORIZED);
    assert_eq!(problem.title(), "Unauthorized");
    assert_eq!(problem.detail(), Some("sign in required"));
}

#[tokio::test]
async fn ctx_into_parts_destructures_in_a_handler() {
    let mut app = App::new(42u32);
    app.get("/parts").input::<()>().handle(split_parts).unwrap();
    let response = app.test_client().get("/parts").send().await.unwrap();
    response.assert_status(StatusCode::OK);
    let view: PartsView = response.json().unwrap();
    assert_eq!(view.state, 42);
    assert_eq!(view.method, "GET");
    assert!(view.version_ok);
    assert!(view.peer_absent);
    assert!(view.extensions_empty);
    assert!(view.raw_absent);
}

#[cfg(feature = "websocket")]
mod websocket_helpers {
    use super::*;
    use keldstone::testing::TestWebSocketError;
    use keldstone::{WebSocketOptions, WebSocketSession};

    #[derive(Input)]
    struct WsInput {
        #[input(query)]
        tag: Option<String>,
        #[input(header = "x-ws-token")]
        token: Option<String>,
    }

    #[derive(Deserialize, JsonSchema)]
    struct ClientMessage {
        text: String,
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct ServerMessage {
        tag: Option<String>,
        token: Option<String>,
        text: String,
    }

    async fn echo_json(mut session: WebSocketSession<WsInput, (), ClientMessage, ServerMessage>) {
        while let Ok(Some(message)) = session.recv().await {
            let tag = session.input.tag.clone();
            let token = session.input.token.clone();
            if session
                .send(ServerMessage {
                    tag,
                    token,
                    text: message.text,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    }

    fn websocket_app() -> App<()> {
        let mut app = App::new(());
        app.websocket("/ws")
            .input::<WsInput>()
            .messages::<ClientMessage, ServerMessage>()
            .handle(echo_json)
            .unwrap();
        app.websocket("/ws-protocol")
            .input::<WsInput>()
            .messages::<ClientMessage, ServerMessage>()
            .options(WebSocketOptions::new().protocols(["chat"]))
            .handle(echo_json)
            .unwrap();
        app
    }

    #[tokio::test]
    async fn test_server_websocket_helper_round_trips_text_json_and_closes() {
        let server = TestServer::start(websocket_app()).await.unwrap();
        let mut socket = server
            .connect_ws_with_headers("/ws?tag=query", &[("x-ws-token", "secret")])
            .await
            .unwrap();
        assert_eq!(socket.handshake_status(), StatusCode::SWITCHING_PROTOCOLS);

        socket.send_text(r#"{"text":"hello"}"#).await.unwrap();
        let message: ServerMessage =
            tokio::time::timeout(Duration::from_secs(2), socket.next_json())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        assert_eq!(message.text, "hello");
        assert_eq!(message.tag.as_deref(), Some("query"));
        assert_eq!(message.token.as_deref(), Some("secret"));

        socket
            .send_json(&serde_json::json!({"text": "second"}))
            .await
            .unwrap();
        let text = tokio::time::timeout(Duration::from_secs(2), socket.next_text())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["text"], "second");
        assert_eq!(value["token"], "secret");

        socket.close().await.unwrap();
        let closed = tokio::time::timeout(Duration::from_secs(2), socket.next_text())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(closed, None);
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn test_server_websocket_helper_supports_headers_and_rejections() {
        let server = TestServer::start(websocket_app()).await.unwrap();
        let mut socket = server
            .connect_ws_with_headers("/ws-protocol", &[("sec-websocket-protocol", "chat")])
            .await
            .unwrap();
        assert_eq!(
            socket.handshake_header_str("sec-websocket-protocol"),
            Some("chat")
        );
        socket.close().await.unwrap();
        drop(socket);

        let error = server.connect_ws("/missing").await.unwrap_err();
        assert!(matches!(
            error,
            TestWebSocketError::Rejected { status, .. } if status == StatusCode::NOT_FOUND
        ));
        server.shutdown().await.unwrap();
    }
}

#[cfg(feature = "sse")]
mod sse_helpers {
    use super::*;
    use futures_util::StreamExt;
    use keldstone::testing::TestSseError;
    use keldstone::{Sse, SseEvent};

    async fn events(_ctx: Ctx<(), ()>) -> Sse {
        Sse::new(stream::iter([
            Ok(SseEvent::data("one").event("message").id("1")),
            Ok(SseEvent::data("line1\nline2")
                .event("multi")
                .id("2")
                .retry(Duration::from_millis(250))),
        ]))
    }

    #[derive(Input)]
    struct SseHeaderInput {
        #[input(header = "last-event-id")]
        last_event_id: Option<String>,
    }

    async fn header_events(ctx: Ctx<SseHeaderInput, ()>) -> Sse {
        let last = ctx
            .input
            .last_event_id
            .clone()
            .unwrap_or_else(|| "none".to_owned());
        Sse::new(stream::iter([Ok(SseEvent::data(last).event("replay"))]))
    }

    async fn chunked_events(_ctx: Ctx<(), ()>) -> Response {
        let chunks = [
            Ok::<Bytes, std::io::Error>(Bytes::from_static(b"event: split\n")),
            Ok(Bytes::from_static(b"id: 9\n")),
            Ok(Bytes::from_static(b"data: line ")),
            Ok(Bytes::from_static(b"one\n")),
            Ok(Bytes::from_static(b"data: line two\n\n")),
            Ok(Bytes::from_static(b"data: next")),
            Ok(Bytes::from_static(b"\n\n")),
        ];
        Response::new(StatusCode::OK, ResponseBody::stream(stream::iter(chunks))).with_header(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static("text/event-stream"),
        )
    }

    async fn plain(_ctx: Ctx<(), ()>) -> keldstone::Text<&'static str> {
        keldstone::Text("ok")
    }

    fn sse_app() -> App<()> {
        let mut app = App::new(());
        app.get("/events").input::<()>().handle(events).unwrap();
        app.get("/events-header")
            .input::<SseHeaderInput>()
            .handle(header_events)
            .unwrap();
        app.get("/events-chunked")
            .input::<()>()
            .handle(chunked_events)
            .unwrap();
        app.get("/plain").input::<()>().handle(plain).unwrap();
        app
    }

    #[tokio::test]
    async fn test_server_sse_helper_parses_events_chunks_headers_and_close() {
        let server = TestServer::start(sse_app()).await.unwrap();

        let mut stream = server.connect_sse("/events").await.unwrap();
        let first = stream.next_event().await.unwrap().unwrap();
        assert_eq!(first.data(), "one");
        assert_eq!(first.event(), Some("message"));
        assert_eq!(first.id(), Some("1"));
        let second = stream.next_event().await.unwrap().unwrap();
        assert_eq!(second.data(), "line1\nline2");
        assert_eq!(second.event(), Some("multi"));
        assert_eq!(second.id(), Some("2"));
        assert_eq!(second.retry_ms(), Some(250));
        assert!(stream.next_event().await.is_none());
        drop(stream);

        let mut stream = server
            .connect_sse_with_headers("/events-header", &[("Last-Event-ID", "42")])
            .await
            .unwrap();
        let replay = stream.next().await.unwrap().unwrap();
        assert_eq!(replay.data(), "42");
        assert_eq!(replay.event(), Some("replay"));
        assert!(stream.next_event().await.is_none());
        drop(stream);

        let mut stream = server.connect_sse("/events-chunked").await.unwrap();
        let split = stream.next_event().await.unwrap().unwrap();
        assert_eq!(split.event(), Some("split"));
        assert_eq!(split.id(), Some("9"));
        assert_eq!(split.data(), "line one\nline two");
        let next = stream.next_event().await.unwrap().unwrap();
        assert_eq!(next.data(), "next");
        assert!(stream.next_event().await.is_none());
        drop(stream);

        let error = server.connect_sse("/plain").await.unwrap_err();
        assert!(matches!(error, TestSseError::Response(_)));
        let error = server
            .connect_sse("/events\r\nX-Injected: yes")
            .await
            .unwrap_err();
        assert!(matches!(error, TestSseError::Response(_)));
        server.shutdown().await.unwrap();
    }
}
