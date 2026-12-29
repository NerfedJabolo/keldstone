# keldstone-lambda

AWS Lambda / API Gateway event adapter for Keldstone. It converts buffered API
Gateway events into Keldstone in-process requests and converts application
responses back into the API Gateway JSON response shape.

The adapter uses Keldstone's production `in-process` feature, not the `testing`
feature. Middleware, guards, route layers, request extensions, and application
state all run through the normal application dispatch path. It has no AWS SDK
or Lambda runtime dependency; use whichever runtime crate you prefer to receive
the event and return the response value.

Supported event shapes:

- API Gateway HTTP API payload format 2.0 (`version: "2.0"`).
- API Gateway REST API Lambda proxy integration (`httpMethod`, payload format
  1.0).

## Usage

```rust
use keldstone::{App, Ctx, Response};
use keldstone_lambda::LambdaAdapter;
use serde_json::json;

async fn hello(_ctx: Ctx<(), ()>) -> Response {
    Response::full(http::StatusCode::OK, b"hello".to_vec())
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.get("/hello").input::<()>().handle(hello).unwrap();
    app
}

let adapter = LambdaAdapter::new(app());
let event = json!({
    "version": "2.0",
    "rawPath": "/hello",
    "rawQueryString": "",
    "requestContext": { "http": { "method": "GET" } }
});
let response = adapter
    .invoke_value(event)
    .await
    .unwrap_or_else(|error| error.to_value());
```

`invoke_value` takes a `serde_json::Value` and returns the serialized API
Gateway response value directly. For typed handling, parse the event and call
`handle`:

```rust
use keldstone_lambda::{ApiGatewayEvent, LambdaAdapter};

let adapter = LambdaAdapter::new(app());
let event = ApiGatewayEvent::from_value(event)?;
let response = adapter.handle(event).await?;
let value = response.to_value();
```

`LambdaAdapter::handle` returns a `LambdaResponse` with `status_code()`,
`headers()`, `body()`, and `is_base64_encoded()` accessors. `LambdaResponse`
also implements `serde::Serialize`.

## Request mapping

- Method, path, and query are validated and converted to an origin-form
  request target. Invalid methods, paths, headers, and base64 payloads map to
  `LambdaError::InvalidEvent`.
- HTTP API v2 preserves `rawPath` and `rawQueryString` verbatim. Its `cookies`
  array becomes one `cookie` request header (joined with `; `). `headers`
  values already combined by API Gateway are preserved as supplied.
- REST API v1 uses `multiValueHeaders` first and fills in names from `headers`
  when the multi-value map does not provide them. Query parameters come from
  `multiValueQueryStringParameters` and `queryStringParameters`; because API
  Gateway supplies decoded v1 values, the query is re-encoded with form
  encoding.
- The body is decoded from base64 when `isBase64Encoded` is true. Request body
  limits apply to the decoded bytes.
- The request is invoked with Keldstone's default `http` scheme and HTTP/1.1
  because API Gateway events do not carry a trustworthy listener scheme for
  the in-process context.

## Response mapping

- `statusCode`, `headers`, `body`, and `isBase64Encoded` are always returned.
- HTTP API v2: duplicate non-cookie response headers are comma-joined in
  `headers`. `set-cookie` fields are returned in the top-level `cookies` array
  instead of the headers map.
- REST API v1: `headers` contains the first value for each name and
  `multiValueHeaders` contains every value, preserving duplicate headers and
  multiple `set-cookie` fields.
- Bodies are base64 encoded when they are not valid UTF-8 or when a non-textual
  `content-type` is present. A missing `content-type` is treated as text when
  the body is valid UTF-8.
- Hop-by-hop headers and `content-length` are omitted. Response header values
  that are not valid UTF-8 are omitted because JSON cannot represent them.
- Streaming application responses are buffered and collected up to the
  configured response body limit.

## Limits and errors

Defaults are 6 MiB for request bodies, 6 MiB for response bodies, 64 KiB of
request header names and values, and 256 request header fields. Configure them
through `LambdaLimits`:

```rust
use keldstone_lambda::{LambdaAdapter, LambdaLimits};

let limits = LambdaLimits::new()
    .with_max_request_body_bytes(1024 * 1024)
    .with_max_response_body_bytes(2 * 1024 * 1024)
    .with_max_header_bytes(16 * 1024)
    .with_max_header_count(64);
let adapter = LambdaAdapter::new(app()).with_limits(limits);
```

The request body limit is checked before base64 decoding for base64 events, and
the response body limit is enforced while collecting both fixed and streaming
responses. The header byte count includes the `cookie` field synthesized from
HTTP API v2's `cookies` array.

`LambdaError` is intentionally free of parser, request-builder, and stream
detail. `Display` exposes a stable message; `code()` exposes a stable machine
code; `to_response()`/`to_value()` produce a generic API Gateway error response
that does not include internal detail:

| Error | Code | Status |
| --- | --- | --- |
| `InvalidEvent` | `invalid_event` | 400 |
| `RequestBodyTooLarge` | `request_body_too_large` | 413 |
| `HeadersTooLarge` | `headers_too_large` | 431 |
| `TooManyHeaders` | `too_many_headers` | 431 |
| `ResponseBodyTooLarge` | `response_body_too_large` | 500 |
| `InvocationFailed` | `invocation_failed` | 500 |

Application guard, middleware, and fallback responses (for example a guard's
`401 Unauthorized` or a route's `404`) are normal successful adapter results,
not `LambdaError` values.

## Limitations

- This is not a TCP/HTTP server. It does not bind a listener or run a HTTP
  server loop.
- It is not a Lambda runtime. It does not poll for events, manage lifecycle or
  retries, read credentials, or invoke AWS APIs.
- Request and response bodies are buffered in full. There is no request body
  streaming, response streaming, or WebSocket support.
- Only API Gateway HTTP API v2 and REST API proxy v1 events are supported. ALB
  and other event sources are not claimed; fields outside the request mapping
  and `requestContext` metadata are not exposed to the application.
- REST API v1 `path` is used as API Gateway supplies it; only the query is
  reconstructed. Response trailers are not mapped.
- v1 query parameters are re-encoded from decoded values, so the exact query
  byte ordering and percent-encoding may differ from the original URL. Query
  parameter names are iterated in sorted map order.
- No headers are synthesized except the `cookie` field built from HTTP API v2's
  `cookies` array. Missing `host` or forwarding headers stay missing.
- The in-process request uses the default scheme and HTTP/1.1 version, and no
  transport timeouts, wire body limits, or connection semantics are applied;
  callers configure the adapter's own `LambdaLimits`.

## Verification

```sh
cargo test -p keldstone-lambda
cargo clippy -p keldstone-lambda --all-targets -- -D warnings
cargo fmt -p keldstone-lambda -- --check
RUSTDOCFLAGS="-D warnings" cargo doc -p keldstone-lambda --no-deps
```
