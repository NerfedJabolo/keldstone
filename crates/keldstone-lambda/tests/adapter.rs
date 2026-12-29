use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http::{HeaderName, HeaderValue, StatusCode, header};
use keldstone::{
    App, Ctx, Layer, Middleware, Next, NextHttp, ProblemDetails, RequestContext, Response,
    ResponseBody, ResponseFuture,
};
use keldstone_lambda::{ApiGatewayEvent, LambdaAdapter, LambdaError, LambdaLimits};
use serde_json::{Value, json};

struct AppState {
    label: &'static str,
}

struct AuthUser(&'static str);
struct RouteLayerMarker(&'static str);
struct AppMiddlewareMarker(&'static str);

struct AppMarkerMiddleware;

impl<S> Middleware<S> for AppMarkerMiddleware
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            ctx.extensions_mut()
                .insert(AppMiddlewareMarker("app-middleware"));
            next.run(ctx).await
        })
    }
}

struct RouteMarkerLayer;

impl<C, S> Layer<C, S> for RouteMarkerLayer
where
    C: Send + 'static,
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, mut ctx: Ctx<C, S>, next: Next<'a, C, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            ctx.extensions_mut().insert(RouteLayerMarker("route-layer"));
            next.run(ctx).await
        })
    }
}

async fn require_api_key(mut ctx: Ctx<(), AppState>) -> Result<Ctx<(), AppState>, ProblemDetails> {
    let key = ctx
        .raw_request()
        .and_then(|request| request.headers.get("x-api-key"))
        .and_then(|value| value.to_str().ok());
    if key != Some("secret") {
        return Err(ProblemDetails::new(
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
        ));
    }
    ctx.extensions_mut().insert(AuthUser("admin"));
    Ok(ctx)
}

async fn echo(ctx: Ctx<(), AppState>) -> Response {
    let request = ctx.raw_request().expect("raw request is enabled");
    let x_multi: Vec<String> = request
        .headers
        .get_all("x-multi")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_owned)
        .collect();
    let value = json!({
        "method": request.method.as_str(),
        "target": request.target,
        "path": request.path,
        "query": request.query,
        "body": String::from_utf8_lossy(&request.body),
        "x_test": request.headers.get("x-test").and_then(|value| value.to_str().ok()),
        "x_extra": request.headers.get("x-extra").and_then(|value| value.to_str().ok()),
        "x_multi": x_multi,
        "cookie": request.headers.get("cookie").and_then(|value| value.to_str().ok()),
        "host": request.headers.get("host").and_then(|value| value.to_str().ok()),
        "app_middleware": ctx
            .extensions()
            .get::<AppMiddlewareMarker>()
            .map(|marker| marker.0),
        "layer": ctx
            .extensions()
            .get::<RouteLayerMarker>()
            .map(|marker| marker.0),
        "user": ctx.extensions().get::<AuthUser>().map(|user| user.0),
        "state": ctx.state().label,
        "scheme": request.scheme.as_str(),
        "version": request.version.as_str(),
    });
    Response::full(
        StatusCode::CREATED,
        serde_json::to_vec(&value).expect("echo JSON serializes"),
    )
    .with_header(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    )
    .with_header(
        HeaderName::from_static("x-custom"),
        HeaderValue::from_static("kept"),
    )
}

async fn binary_echo(ctx: Ctx<(), AppState>) -> Response {
    let request = ctx.raw_request().expect("raw request is enabled");
    Response::full(StatusCode::OK, request.body.clone())
        .with_header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        )
        .with_header(
            HeaderName::from_static("x-binary"),
            HeaderValue::from_static("yes"),
        )
}

async fn multi_response(_ctx: Ctx<(), AppState>) -> Response {
    let mut response = Response::full(StatusCode::ACCEPTED, b"multi".to_vec())
        .with_header(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))
        .with_header(
            HeaderName::from_static("x-custom"),
            HeaderValue::from_static("kept"),
        )
        .with_header(header::CONNECTION, HeaderValue::from_static("close"))
        .with_header(header::CONTENT_LENGTH, HeaderValue::from_static("999"));
    response.headers_mut().append(
        HeaderName::from_static("x-multi"),
        HeaderValue::from_static("one"),
    );
    response.headers_mut().append(
        HeaderName::from_static("x-multi"),
        HeaderValue::from_static("two"),
    );
    response
        .headers_mut()
        .append(header::SET_COOKIE, HeaderValue::from_static("a=1; Path=/"));
    response
        .headers_mut()
        .append(header::SET_COOKIE, HeaderValue::from_static("b=2; Path=/"));
    response
}

async fn large(_ctx: Ctx<(), AppState>) -> Response {
    Response::full(StatusCode::OK, b"0123456789".to_vec())
        .with_header(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))
}

async fn streamed(_ctx: Ctx<(), AppState>) -> Response {
    let stream = futures_util::stream::iter([
        Ok::<Bytes, std::io::Error>(Bytes::from_static(b"hello ")),
        Ok(Bytes::from_static(b"world")),
    ]);
    Response::new(StatusCode::OK, ResponseBody::stream(stream))
        .with_header(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))
}

fn test_app() -> App<AppState> {
    let mut app = App::new(AppState { label: "state" });
    app.post("/echo")
        .input::<()>()
        .with_raw_request()
        .layer(RouteMarkerLayer)
        .guard(require_api_key)
        .handle(echo)
        .expect("echo route registers");
    app.post("/binary")
        .input::<()>()
        .with_raw_request()
        .handle(binary_echo)
        .expect("binary route registers");
    app.get("/multi")
        .input::<()>()
        .handle(multi_response)
        .expect("multi route registers");
    app.get("/large")
        .input::<()>()
        .handle(large)
        .expect("large route registers");
    app.get("/stream")
        .input::<()>()
        .handle(streamed)
        .expect("stream route registers");
    app.layer(AppMarkerMiddleware)
}

fn v2_event(method: &str, path: &str) -> Value {
    json!({
        "version": "2.0",
        "rawPath": path,
        "rawQueryString": "",
        "requestContext": { "http": { "method": method } },
    })
}

fn v1_event(method: &str, path: &str) -> Value {
    json!({
        "version": "1.0",
        "httpMethod": method,
        "path": path,
    })
}

#[tokio::test]
async fn v2_handle_preserves_request_parts_and_runs_the_full_app_pipeline() {
    let adapter = LambdaAdapter::new(test_app());
    let event = serde_json::from_value::<ApiGatewayEvent>(json!({
        "version": "2.0",
        "rawPath": "/echo",
        "rawQueryString": "page=2&tag=a%20b&tag=c",
        "headers": {
            "host": "api.example.test",
            "x-api-key": "secret",
            "x-test": "yes",
            "x-multi": "one,two",
        },
        "cookies": ["session=abc", "theme=dark"],
        "requestContext": { "http": { "method": "POST" } },
        "body": "request body",
        "isBase64Encoded": false,
    }))
    .expect("HTTP API v2 event deserializes");

    let response = adapter.handle(event).await.expect("event is accepted");

    assert_eq!(response.status_code(), 201);
    assert!(!response.is_base64_encoded());
    assert!(
        response
            .headers()
            .contains(&("content-type".to_owned(), "application/json".to_owned()))
    );
    assert!(
        response
            .headers()
            .contains(&("x-custom".to_owned(), "kept".to_owned()))
    );

    let value = response.to_value();
    assert_eq!(value["statusCode"], 201);
    assert_eq!(value["isBase64Encoded"], false);
    assert_eq!(value["headers"]["content-type"], "application/json");
    assert_eq!(value["headers"]["x-custom"], "kept");
    assert!(value.get("cookies").is_none());

    let echo: Value = serde_json::from_slice(response.body()).expect("response body is JSON");
    assert_eq!(echo["method"], "POST");
    assert_eq!(echo["target"], "/echo?page=2&tag=a%20b&tag=c");
    assert_eq!(echo["path"], "/echo");
    assert_eq!(echo["query"], "page=2&tag=a%20b&tag=c");
    assert_eq!(echo["body"], "request body");
    assert_eq!(echo["x_test"], "yes");
    assert_eq!(echo["x_multi"], json!(["one,two"]));
    assert_eq!(echo["cookie"], "session=abc; theme=dark");
    assert_eq!(echo["host"], "api.example.test");
    assert_eq!(echo["app_middleware"], "app-middleware");
    assert_eq!(echo["layer"], "route-layer");
    assert_eq!(echo["user"], "admin");
    assert_eq!(echo["state"], "state");
    assert_eq!(echo["scheme"], "http");
    assert_eq!(echo["version"], "HTTP/1.1");
}

#[tokio::test]
async fn v2_guard_short_circuit_is_returned_as_a_lambda_response() {
    let adapter = LambdaAdapter::new(test_app());
    let event = json!({
        "version": "2.0",
        "rawPath": "/echo",
        "rawQueryString": "",
        "requestContext": { "http": { "method": "POST" } },
    });

    let response = adapter
        .invoke_value(event)
        .await
        .expect("guard responses are normal Lambda responses");

    assert_eq!(response["statusCode"], 401);
    assert_eq!(response["isBase64Encoded"], false);
    assert_eq!(
        response["headers"]["content-type"],
        "application/problem+json"
    );
}

#[tokio::test]
async fn v1_invoke_value_preserves_multi_value_headers_and_query_parameters() {
    let adapter = LambdaAdapter::new(test_app());
    let event = json!({
        "version": "1.0",
        "httpMethod": "POST",
        "path": "/echo",
        "headers": {
            "host": "rest.example.test",
            "x-api-key": "secret",
            "x-test": "single",
            "x-extra": "kept",
            "x-multi": "ignored",
        },
        "multiValueHeaders": {
            "x-multi": ["one", "two"],
        },
        "queryStringParameters": {
            "page": "2",
            "fallback": "kept",
        },
        "multiValueQueryStringParameters": {
            "page": ["3"],
            "tag": ["a b", "c"],
        },
        "body": "request body",
        "isBase64Encoded": false,
    });

    let response = adapter
        .invoke_value(event)
        .await
        .expect("event is accepted");

    assert_eq!(response["statusCode"], 201);
    assert_eq!(response["isBase64Encoded"], false);
    assert_eq!(response["headers"]["content-type"], "application/json");
    assert_eq!(response["headers"]["x-custom"], "kept");
    assert_eq!(
        response["multiValueHeaders"]["content-type"],
        json!(["application/json"])
    );
    assert_eq!(response["multiValueHeaders"]["x-custom"], json!(["kept"]));
    assert!(response.get("cookies").is_none());

    let echo: Value = serde_json::from_str(response["body"].as_str().expect("JSON body string"))
        .expect("echo body is JSON");
    assert_eq!(echo["method"], "POST");
    assert_eq!(echo["target"], "/echo?page=3&tag=a+b&tag=c&fallback=kept");
    assert_eq!(echo["path"], "/echo");
    assert_eq!(echo["query"], "page=3&tag=a+b&tag=c&fallback=kept");
    assert_eq!(echo["body"], "request body");
    assert_eq!(echo["x_test"], "single");
    assert_eq!(echo["x_extra"], "kept");
    assert_eq!(echo["x_multi"], json!(["one", "two"]));
    assert_eq!(echo["host"], "rest.example.test");
    assert_eq!(echo["state"], "state");
    assert_eq!(echo["layer"], "route-layer");
    assert_eq!(echo["user"], "admin");
}

#[tokio::test]
async fn v1_base64_request_and_binary_response_round_trip() {
    let adapter = LambdaAdapter::new(test_app());
    let body = b"\x00\xffbinary\x01";
    let encoded = STANDARD.encode(body);
    let event = json!({
        "version": "1.0",
        "httpMethod": "POST",
        "path": "/binary",
        "headers": { "host": "rest.example.test" },
        "body": encoded,
        "isBase64Encoded": true,
    });

    let response = adapter
        .invoke_value(event)
        .await
        .expect("base64 event is accepted");

    assert_eq!(response["statusCode"], 200);
    assert_eq!(response["isBase64Encoded"], true);
    assert_eq!(
        response["headers"]["content-type"],
        "application/octet-stream"
    );
    assert_eq!(response["headers"]["x-binary"], "yes");
    assert_eq!(
        response["multiValueHeaders"]["content-type"],
        json!(["application/octet-stream"])
    );
    assert_eq!(response["multiValueHeaders"]["x-binary"], json!(["yes"]));
    assert!(response.get("cookies").is_none());

    let returned = response["body"].as_str().expect("base64 body string");
    assert_eq!(returned, encoded);
    assert_eq!(
        STANDARD.decode(returned).expect("response body decodes"),
        body
    );
}

#[tokio::test]
async fn v2_response_maps_duplicate_headers_and_cookies() {
    let adapter = LambdaAdapter::new(test_app());
    let event = json!({
        "version": "2.0",
        "rawPath": "/multi",
        "rawQueryString": "",
        "headers": null,
        "cookies": null,
        "body": null,
        "requestContext": { "http": { "method": "GET" } },
        "isBase64Encoded": false,
    });

    let response = adapter
        .invoke_value(event)
        .await
        .expect("event is accepted");

    assert_eq!(response["statusCode"], 202);
    assert_eq!(response["body"], "multi");
    assert_eq!(response["isBase64Encoded"], false);

    let headers = response["headers"].as_object().expect("headers object");
    assert_eq!(headers["content-type"], "text/plain");
    assert_eq!(headers["x-custom"], "kept");
    assert_eq!(headers["x-multi"], "one, two");
    assert!(!headers.contains_key("set-cookie"));
    assert!(!headers.contains_key("connection"));
    assert!(!headers.contains_key("content-length"));
    assert_eq!(response["cookies"], json!(["a=1; Path=/", "b=2; Path=/"]));
}

#[tokio::test]
async fn v1_response_maps_duplicate_headers_and_cookies() {
    let adapter = LambdaAdapter::new(test_app());
    let event = v1_event("GET", "/multi");

    let response = adapter
        .invoke_value(event)
        .await
        .expect("event is accepted");

    assert_eq!(response["statusCode"], 202);
    assert_eq!(response["body"], "multi");
    assert_eq!(response["isBase64Encoded"], false);
    assert!(response.get("cookies").is_none());

    let headers = response["headers"].as_object().expect("headers object");
    assert_eq!(headers["content-type"], "text/plain");
    assert_eq!(headers["x-custom"], "kept");
    assert_eq!(headers["x-multi"], "one");
    assert_eq!(headers["set-cookie"], "a=1; Path=/");
    assert!(!headers.contains_key("connection"));
    assert!(!headers.contains_key("content-length"));

    assert_eq!(
        response["multiValueHeaders"]["x-multi"],
        json!(["one", "two"])
    );
    assert_eq!(
        response["multiValueHeaders"]["set-cookie"],
        json!(["a=1; Path=/", "b=2; Path=/"])
    );
    assert!(response["multiValueHeaders"].get("connection").is_none());
    assert!(
        response["multiValueHeaders"]
            .get("content-length")
            .is_none()
    );
}

#[tokio::test]
async fn request_body_limits_reject_before_invocation() {
    let limits = LambdaLimits::new().with_max_request_body_bytes(4);
    let adapter = LambdaAdapter::new(test_app()).with_limits(limits);
    assert_eq!(adapter.limits().max_request_body_bytes(), 4);

    let mut event = v2_event("POST", "/binary");
    event["body"] = json!("hello");
    let error = adapter
        .invoke_value(event)
        .await
        .expect_err("oversized body is rejected");
    assert_eq!(error, LambdaError::RequestBodyTooLarge { limit: 4 });
    assert_eq!(error.status_code(), 413);

    let mut event = v2_event("POST", "/binary");
    event["body"] = json!(STANDARD.encode([b'x'; 5]));
    event["isBase64Encoded"] = json!(true);
    let error = adapter
        .invoke_value(event)
        .await
        .expect_err("oversized decoded body is rejected");
    assert_eq!(error, LambdaError::RequestBodyTooLarge { limit: 4 });

    let response = error.to_value();
    assert_eq!(response["statusCode"], 413);
    assert_eq!(response["isBase64Encoded"], false);
    assert_eq!(response["headers"]["content-type"], "application/json");
    assert_eq!(
        response["body"],
        json!(r#"{"error":"request_body_too_large"}"#)
    );
}

#[tokio::test]
async fn header_limits_are_enforced_on_the_incoming_event() {
    let adapter =
        LambdaAdapter::new(test_app()).with_limits(LambdaLimits::new().with_max_header_bytes(15));
    let mut event = v2_event("GET", "/multi");
    event["headers"] = json!({ "x-test": "0123456789" });
    let error = adapter
        .invoke_value(event)
        .await
        .expect_err("oversized headers are rejected");
    assert_eq!(error, LambdaError::HeadersTooLarge { limit: 15 });
    assert_eq!(error.status_code(), 431);

    let adapter =
        LambdaAdapter::new(test_app()).with_limits(LambdaLimits::new().with_max_header_count(1));
    let mut event = v2_event("GET", "/multi");
    event["headers"] = json!({ "x-test": "yes" });
    event["cookies"] = json!(["session=abc"]);
    let error = adapter
        .invoke_value(event)
        .await
        .expect_err("the synthesized cookie field counts toward the limit");
    assert_eq!(error, LambdaError::TooManyHeaders { limit: 1 });
    assert_eq!(error.status_code(), 431);
}

#[tokio::test]
async fn response_body_limits_apply_to_buffered_and_streaming_bodies() {
    let adapter = LambdaAdapter::new(test_app())
        .with_limits(LambdaLimits::new().with_max_response_body_bytes(4));
    let error = adapter
        .invoke_value(v2_event("GET", "/large"))
        .await
        .expect_err("oversized buffered response is rejected");
    assert_eq!(error, LambdaError::ResponseBodyTooLarge { limit: 4 });
    assert_eq!(error.status_code(), 500);
    assert_eq!(
        error.to_value()["body"],
        json!(r#"{"error":"response_body_too_large"}"#)
    );

    let adapter = LambdaAdapter::new(test_app());
    let response = adapter
        .invoke_value(v2_event("GET", "/stream"))
        .await
        .expect("streaming response is buffered");
    assert_eq!(response["statusCode"], 200);
    assert_eq!(response["body"], "hello world");
    assert_eq!(response["isBase64Encoded"], false);
    assert_eq!(response["headers"]["content-type"], "text/plain");

    let adapter = LambdaAdapter::new(test_app())
        .with_limits(LambdaLimits::new().with_max_response_body_bytes(5));
    let error = adapter
        .invoke_value(v2_event("GET", "/stream"))
        .await
        .expect_err("streaming response uses the same limit");
    assert_eq!(error, LambdaError::ResponseBodyTooLarge { limit: 5 });
}

#[tokio::test]
async fn malformed_events_map_to_safe_invalid_event_errors() {
    let adapter = LambdaAdapter::new(test_app());

    let invalid_events = [
        json!({}),
        json!({ "version": "2.0" }),
        json!({
            "version": "2.0",
            "rawPath": "/multi",
            "requestContext": { "http": { "method": "BAD METHOD" } },
        }),
        json!({
            "version": "2.0",
            "rawPath": "multi",
            "requestContext": { "http": { "method": "GET" } },
        }),
        json!({
            "version": "2.0",
            "rawPath": "/multi",
            "headers": { "bad name": "value" },
            "requestContext": { "http": { "method": "GET" } },
        }),
        json!({
            "version": "2.0",
            "rawPath": "/multi",
            "headers": { "x-test": "line\nbreak" },
            "requestContext": { "http": { "method": "GET" } },
        }),
        json!({
            "version": "2.0",
            "rawPath": "/binary",
            "requestContext": { "http": { "method": "POST" } },
            "body": "not base64!!",
            "isBase64Encoded": true,
        }),
        json!({
            "version": "1.0",
            "httpMethod": "POST",
            "path": "/binary",
            "body": "aGVsbG8",
            "isBase64Encoded": true,
        }),
        json!({
            "version": "1.0",
            "httpMethod": "BAD METHOD",
            "path": "/multi",
        }),
    ];

    for event in invalid_events {
        let error = adapter
            .invoke_value(event)
            .await
            .expect_err("malformed event is rejected");
        assert_eq!(error, LambdaError::InvalidEvent);
        assert_eq!(error.to_string(), "invalid API Gateway event");
        assert_eq!(error.status_code(), 400);

        let response = error.to_response();
        assert_eq!(response.status_code(), 400);
        assert!(!response.is_base64_encoded());
        assert_eq!(
            response.to_value()["body"],
            json!("{\"error\":\"invalid_event\"}")
        );
    }

    assert_eq!(
        ApiGatewayEvent::from_json("not JSON").expect_err("invalid JSON"),
        LambdaError::InvalidEvent
    );
    assert!(serde_json::from_str::<ApiGatewayEvent>("{}").is_err());
}

#[test]
fn default_limits_match_the_documented_values() {
    let limits = LambdaLimits::default();
    assert_eq!(
        limits.max_request_body_bytes(),
        LambdaLimits::DEFAULT_MAX_REQUEST_BODY_BYTES
    );
    assert_eq!(
        limits.max_response_body_bytes(),
        LambdaLimits::DEFAULT_MAX_RESPONSE_BODY_BYTES
    );
    assert_eq!(
        limits.max_header_bytes(),
        LambdaLimits::DEFAULT_MAX_HEADER_BYTES
    );
    assert_eq!(
        limits.max_header_count(),
        LambdaLimits::DEFAULT_MAX_HEADER_COUNT
    );
    assert_eq!(limits.max_request_body_bytes(), 6 * 1024 * 1024);
    assert_eq!(limits.max_response_body_bytes(), 6 * 1024 * 1024);
    assert_eq!(limits.max_header_bytes(), 64 * 1024);
    assert_eq!(limits.max_header_count(), 256);
}
