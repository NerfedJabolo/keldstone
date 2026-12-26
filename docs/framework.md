# Rust framework guide (v1.0)

This guide describes the v1.0 Rust framework surface. The public Rust API is
covered by semantic versioning from this milestone. The generated TypeScript
client pipeline is described in the [client guide](client.md).

## Quick start

```rust
use rustify::{App, Ctx, Json, Input, JsonSchema, ProblemDetails};
use serde::Serialize;

#[derive(Input)]
struct GetUser {
    #[input(path)]
    id: u32,
}

#[derive(Serialize, JsonSchema)]
struct User {
    id: u32,
}

async fn get_user(ctx: Ctx<GetUser, ()>) -> Result<Json<User>, ProblemDetails> {
    Ok(Json(User { id: ctx.id }))
}

# async fn build() -> Result<(), rustify::RouteError> {
let mut app = App::new(());
app.get("/users/{id}").input::<GetUser>().handle(get_user)?;
# Ok(())
# }
```

Register typed routes with `.get(...)`, `.post(...)`, `.put(...)`,
`.patch(...)`, `.delete(...)`, `.head(...)`, `.options(...)`, or
`.route(method, path)`. A route without inputs still calls `.input::<()>()`
before `.handle(...)`. Raw routes use `.handle_raw(...)` instead and are
described below.

## Routing

- Patterns start with `/`. A segment is static, `{name}` (one non-empty
  segment), or `{*name}` (the remainder, including `/`, always last).
- Capture names are ASCII identifiers, because contract path field names must
  match them.
- Priority is static, then parameter, then catch-all. A higher-priority branch
  that dead-ends is backtracked. Once a complete path leaf is found, method
  resolution does not fall back to a lower-priority path shape.
- Trailing slashes are significant. A `{param}` segment does not match an empty
  segment. `/files/{*path}` matches `/files/` with an empty `path`, but not
  `/files`.
- Static segments and request paths are matched as raw bytes; percent escapes
  in static segments are not decoded before matching.
- GET routes automatically accept HEAD unless a HEAD route is registered.
  OPTIONS is generated with an `Allow` header unless an OPTIONS route is
  registered. Server-wide `OPTIONS *` returns the union of registered methods.
- A path match with an unsupported method returns 405 with `Allow`. `Allow`
  lists are sorted, include implicit HEAD for GET, and include OPTIONS.
- Registering the same method twice at the same structural path returns
  `RouteError::Conflict`. Invalid patterns and contract/path mismatches are
  also registration errors.

## Input contracts

`#[derive(Input)]` implements `Input` for a named-field struct. Every field
must have exactly one of:

- `#[input(path)]` — parse one path parameter with the field's name;
- `#[input(query)]` — parse query values with the field's name;
- `#[input(body)]` — deserialize the one JSON request body.

At most one body field is allowed. Generics, enums, tuple structs, and unit
structs are not supported. Field names are wire names; renaming is not
available yet.

Path and query attributes can carry scalar constraints:

```rust
# use rustify::Input;
#[derive(Input)]
struct Search {
    #[input(path, min = 1, max = 9999)]
    id: u32,
    #[input(query, min_len = 1, max_len = 64)]
    q: String,
    #[input(query, min = 1, max = 100)]
    limit: Option<u32>,
    #[input(query, min_len = 1, max_len = 20)]
    tags: Vec<String>,
}
```

- `min` and `max` apply to numeric path/query fields and their `Option<T>`
  forms. Integer bounds compare exactly for integer fields; floating-point
  bounds are compared as `f64`.
- `min_len` and `max_len` apply to `String` (Unicode scalar count) and `Vec<T>`
  (element count), including `Option<T>` forms. Query arrays count repeated
  values.
- Unsupported type/constraint combinations fail at compile time. Body fields
  do not accept constraint attributes; shape and conversion rules for JSON
  bodies come from `serde` and the `JsonSchema` contract.
- Constraint violations use the stable issue codes `minimum`, `maximum`,
  `min_length`, and `max_length` with the normal path/query pointer.
- Scalar constraints are server-side validation only. Manifest version 1 does
  not encode them, and generated clients do not reproduce them.

Registration compares the contract's path fields with the pattern parameters.
Missing and extra names are returned as `RouteError::PathContractMismatch`.

Path and query value types:

- A scalar field (`String`, `bool`, integer types, `usize`, `isize`, `f32`,
  `f64`) requires exactly one value.
- `Option<T>` accepts zero or one value.
- `Vec<T>` accepts zero or more values in order.
- Duplicate scalar values return the `duplicate` issue; a missing scalar
  returns `missing`; conversion failure returns `invalid`.

Query strings use form-style decoding: `+` becomes a space and percent escapes
are decoded as UTF-8. Repeated names are preserved. Unknown query fields are
ignored. If a contract declares no query fields, the raw query is not parsed
and malformed query escapes are not rejected by that route.

Path captures are percent-decoded as UTF-8, but `+` remains a literal plus.
Malformed escapes produce `invalid_encoding` with a `#/path/<name>` pointer.

The body field is decoded with `serde` from JSON. A route with a body field
requires `Content-Type: application/json` or a `+json` subtype; otherwise it
returns 415. Body errors use pointers below `#/body`, for example
`#/body/user/name`, and codes `missing`, `invalid_json`, or `invalid_value`.
Validation issues from all contract fields are collected in declaration order
(one issue per field); a malformed path/query encoding aborts before field
decoding with the `#/path` or `#/query` issue.

Validation failures and framework errors use RFC 9457 Problem Details with
`application/problem+json`. Validation problems include an `errors` array whose
entries have `pointer`, `code`, and `message`.

## Handlers and context

Handlers are async functions or closures shaped as
`Fn(Ctx<C, S>) -> Fut`. The returned future must be owned and `'static`, so it
may not borrow from the handler value.

`Ctx<C, S>` contains:

- `input: C` and `Deref<Target = C>`;
- application state through `state()`;
- `method()`, `version()`, and `peer_addr()`;
- typed request `extensions()` and `extensions_mut()`;
- an optionally captured `raw_request()`.

Raw route contexts expose `RawCtx::extensions()` and
`RawCtx::extensions_mut()` as well, so built-in request ids and application
extension values are available to raw handlers.

Success responses can return:

- `Json<T>` — 200 JSON; `T` must also implement `JsonSchema`;
- `Created<T>` — 201 JSON; `T` must also implement `JsonSchema`;
- `NoContent` — 204 with no body;
- a raw engine `Response` for custom headers, status, and streaming;
- `ProblemDetails` or `Result<R, E>` where both sides implement
  `IntoResponse`.

JSON serialization failure becomes a 500 Problem Details response. Outputs are
trusted application data and are not revalidated on the request path. Raw
responses opt out of generated client response metadata; custom response
wrappers opt out unless they implement `IntoResponse::contract`.

### Raw request opt-in

Typed contexts are copy-free by default. Add `.with_raw_request()` to the typed
route builder to capture an owned `RawRequest` (method, version, scheme, target,
path, query, header map, body, peer address, and decoded path parameters). This
copies headers/body/path values per request and is excluded from the
allocation-free typed baseline.

### Routes and route metadata

`#[derive(Input)]` generates schema metadata from the field types using
`JsonSchema`. `Json<T>` and `Created<T>` supply their success status and body
schema; `NoContent` supplies a 204 without a body. Rust routes that have both
input and response metadata can be exported as a deterministic, versioned
contract manifest with `App::contract_manifest()` or
`App::contract_manifest_json()`. Exporting does not bind a socket.

Only schema-bearing typed routes appear in the manifest. Raw routes, raw
responses, HEAD, and OPTIONS are excluded. Schema metadata is lowered to a
narrow manifest model before export; unsupported constructs (64-bit integers,
untagged unions, non-string map keys, recursion, and similar cases) fail with
the route and field in the error message instead of being approximated.

Operation ids default to deterministic method/path names (for example
`getUsersById`). Override one with `.operation_id("getUser")` on the typed
route builder. The [client guide](client.md) documents the manifest, lowering
rules, generated client behavior, and the schema-bearing type requirements.

## Guards

Guards run after input extraction, inside the layers, in registration order.
Register them in order:

```rust
app.get("/admin")
    .input::<()>()
    .guard(require_auth)
    .handle(admin)
    .unwrap();
```

A guard is an async function `Ctx<C, S> -> Result<Ctx<C, S>, ProblemDetails>`.
It returns the context to continue and can insert typed extensions:

```rust
# use rustify::{Ctx, ProblemDetails};
# use http::StatusCode;
# struct User(&'static str);
# async fn require_auth(mut ctx: Ctx<(), ()>) -> Result<Ctx<(), ()>, ProblemDetails> {
if false {
    return Err(ProblemDetails::new(StatusCode::UNAUTHORIZED, "Unauthorized"));
}
ctx.extensions_mut().insert(User("admin"));
Ok(ctx)
# }
```

An `Err` short-circuits the remaining guards and handler with that Problem
Details response. Guard futures are boxed and count as optional allocations.

## Layers

Implement `Layer<C, S>` for middleware that wraps the guard-and-handler
pipeline:

- The first registered layer is outermost.
- A layer receives the typed context and a `Next<C, S>`, and returns a
  `ResponseFuture`.
- Calling `next.run(ctx)` continues; not calling it short-circuits.
- Extensions inserted before `next.run` are visible to inner layers, guards,
  and the handler.
- Layers can mutate the response after awaiting the continuation.

Layer futures and their `Next` boxes allocate per layer. They are optional
functionality and excluded from the typed static-GET allocation baseline.

Current order:

1. input extraction and validation;
2. layers, outermost to innermost;
3. guards, in registration order;
4. handler.

Application-wide and group middleware/route groups are not implemented yet.

## Built-in application layers

Built-ins are configured on the app before serving. Each configuration
consumes and returns the app:

```rust
use rustify::{
    App, CompressionConfig, CorsConfig, RequestIdConfig, TracingConfig,
};

let app = App::new(())
    .with_request_id(RequestIdConfig::new())
    .with_cors(
        CorsConfig::new(["https://app.example"]).allow_credentials(true),
    )
    .with_compression(CompressionConfig::new().min_size(1024))
    .with_tracing(TracingConfig::new());
```

- **Request ids:** generates a UUID v4 per request and returns it in
  `x-request-id` (or `RequestIdConfig::header_name`). The id is inserted into
  typed and raw request extensions as `RequestId`. A valid incoming header can
  be trusted with `accept_incoming(true)`; the default ignores client values.
  Response headers are applied to every response, including routing errors and
  CORS preflights.
- **CORS:** `OPTIONS` requests with `Origin` and
  `Access-Control-Request-Method` are handled before routing and receive `204`.
  Allowed preflights carry the configured grant headers. Disallowed preflights
  also receive `204` but no grant headers, so browsers do not proceed. Actual
  requests with a disallowed `Origin` are served without CORS headers. The
  policy supports exact origins or `permissive()` wildcard origin, allowed
  methods, restricted or any requested headers, exposed headers, credentials,
  and `Max-Age`. Wildcard origins with credentials reflect the origin instead
  of emitting `*`.
- **Compression:** gzip for complete buffered responses with a compressible
  media type, at least `min_size` bytes, no existing `Content-Encoding`, and an
  `Accept-Encoding` value that accepts gzip. `Vary: Accept-Encoding` is added
  to eligible responses. Streaming bodies pass through unchanged. Compression
  runs synchronously on the request task.
- **Tracing:** emits one `tracing` info event per completed request with
  `method`, `path`, `status`, `latency_ms`, and optional `request_id` fields.
  Install a subscriber to collect it. The default is disabled.

With all built-ins disabled, the default typed path remains allocation-free
apart from the erased handler future. Enabling a built-in opts into the
allocations and CPU work it needs. Built-ins run at the application boundary
around the route pipeline; user-defined application-wide middleware is not
implemented.

## Raw routes

```rust
use rustify::{RawCtx, Response};

async fn raw(ctx: RawCtx<()>) -> Response {
    Response::new(http::StatusCode::OK, "plain text")
}

let mut app = rustify::App::new(());
app.get("/raw").handle_raw(raw).unwrap();
```

Raw handlers receive an owned `RawRequest` snapshot and return anything that
implements `IntoResponse`. They have full status/header/body control and can
return a streaming `Response`. Route pattern matching and path parameter
decoding still apply. Raw routes opt out of generated client contracts and
perform no typed content-type validation.

## Lifecycle, timeouts, and panics

`App::bind(addr, ServerConfig)` returns a bound `Server` and a `ServerHandle`.
`Server::serve()` runs until `ServerHandle::shutdown()` requests graceful
shutdown or the engine's shutdown grace period expires. `Server::local_addr`
and `ServerHandle::local_addr` expose the bound address. A lower-level
`serve(listener, app, config, watch::Receiver<bool>)` entry also exists.

The framework applies a default handler timeout of 30 seconds
(`DEFAULT_HANDLER_TIMEOUT`). Configure it with
`App::with_handler_timeout(Duration)`. The budget covers input decoding,
layers, guards, and the handler; exceeding it drops the pipeline future and
returns a 504 Problem Details response.

Panics from the same pipeline are caught and converted into a 500 Problem
Details response. A panic does not terminate the server or the application.
The timeout and panic boundary do not add heap allocations to the typed fast
path.

Streaming response bodies are produced after the handler returns its
`Response`; the handler budget does not limit response streaming. Peer-FIN
cancellation is not implemented; handler timeout is the first-release
application cancellation mechanism (see ADR 0006).

### TLS transport

Native HTTP/1.1 over TLS is available behind the optional `tls` feature
(`rustify = { features = ["tls"] }`):

```rust
use std::time::Duration;
use rustify::{ServerConfig, TlsConfig, TransportConfig};

let tls = TlsConfig::from_pem_files("cert.pem", "key.pem")?;
let transport = TransportConfig::new()
    .tls(tls)
    .handshake_timeout(Duration::from_secs(10));
let (server, handle) = app
    .bind_transport("0.0.0.0:443", ServerConfig::default(), transport)
    .await?;
```

`App::bind` remains plain HTTP/1.1; `App::bind_transport` and
`Server::bind_transport` select the transport. TLS connections use TLS 1.2 or
1.3 and the existing HTTP/1.1 engine with `Scheme::Https` unless HTTP/2 is
also configured. `TlsConfig::from_pem` accepts PEM bytes, while `from_rustls`
is the escape hatch for an already-built `rustls::ServerConfig` (for example
SNI or mTLS policy). The convenience API supports one certificate and does not
reload certificates.
Low-level engine callers can use `rustify_http::serve_transport` with the same
`TransportConfig`.

### HTTP/2 transport

HTTP/2 is available behind the optional `http2` feature
(`rustify = { features = ["tls", "http2"] }`, or `["http2"]` for h2c only).
It can run over TLS with ALPN, or as a prior-knowledge h2c listener without
TLS:

```rust
use rustify::{Http2Config, TlsConfig, TransportConfig};

let h2 = Http2Config::new()
    .max_concurrent_streams(64)?
    .max_in_flight_requests(512)?;

let transport = TransportConfig::new()
    .tls(TlsConfig::from_pem_files("cert.pem", "key.pem")?)
    .http2(h2);
let (server, handle) = app
    .bind_transport("0.0.0.0:443", ServerConfig::default(), transport)
    .await?;

// Prior-knowledge h2c, with no TLS and no HTTP/1.1 fallback.
let h2c = TransportConfig::new().http2(Http2Config::new());
```

With both TLS and HTTP/2 configured, listeners offer ALPN `h2` followed by
`http/1.1`; a client that does not negotiate h2 uses the existing HTTP/1.1
engine. HTTP/2 without TLS accepts prior-knowledge h2c only; there is no
protocol sniffing and no HTTP/1.1 `Upgrade: h2c`. `Http2Config` defaults to 32
concurrent streams per connection and 256 in-flight requests per listener;
both builder methods validate before returning the configuration.

`App::bind` and `App::bind_transport` keep the plain HTTP/1.1 default unless
`TransportConfig::http2` is set. Request bodies are buffered under the existing
`Limits.max_body_bytes`; response bodies can stream with h2 send-window
backpressure. HTTP/2 uses `Version::Http2` and `Scheme::Https` over TLS or
`Scheme::Http` for h2c.

Runnable framework examples are
[tls_http2.rs](../crates/rustify/examples/tls_http2.rs) and
[h2c.rs](../crates/rustify/examples/h2c.rs).

## Allocation evidence

`crates/rustify/tests/allocation.rs` runs the typed framework on a
current-thread server thread with a counting allocator. Across 10 steady-state
keep-alive static GETs after warmup it observes exactly 10 server-thread
allocations: one erased endpoint future per request. Routing, path/query
setup, context construction, typed `Input for ()` decoding, the handler
future, timeout, and panic isolation add no further heap allocations.

Typed input decoding, raw request capture, guards, and layers can allocate and
are documented as optional costs. Built-ins are also optional costs when
enabled. The M4 gate report records host-limited measurements and the
outstanding dedicated-host parity check in
[the M4 gate report](../benchmarks/results/2026-12-25-m4-rust-v1-gate.md).

## Current limitations

The consolidated list is in [Limitations and non-goals](limitations.md).

- No route groups or user-defined application-wide middleware yet; built-in
  app layers are configured with `App::with_*`, and typed layers are
  per-route.
- No typed header extractors; use raw request capture or a raw route.
- Input constraints cover numeric `min`/`max` and `String`/`Vec` length only;
  there are no pattern, format, or enum constraints. Body constraints are not
  expressed in the contract attributes.
- Scalar constraints are not encoded in manifest version 1 or enforced by the
  generated TypeScript client; the server still enforces them.
- No wire-name renaming for input fields.
- No borrowed zero-copy raw route handler; raw request snapshots are owned.
- Request bodies remain fully buffered, as fixed by the M1 engine.
- Built-in compression applies only to complete buffered responses.
- Native TLS and HTTP/2 are feature-gated behind `tls` and `http2`; HTTP/1.1
  remains the default. Clear-text HTTP/2 is prior-knowledge only, and
  HTTP/1.1 Upgrade to h2c is not supported.
- Generated clients cover schema-bearing non-HEAD/OPTIONS routes only; see the
  [client guide](client.md) for the supported schema subset.
