# Rust framework guide (v1.0)

This guide describes the v1.0 Rust framework surface. The public Rust API is
covered by semantic versioning from this milestone. The generated TypeScript
client pipeline is described in the [client guide](client.md).

Choosing between the core features and an official companion crate is covered
by [which crate do I use?](which-crate.md); the compact ordering and scope
cheatsheet is [middleware ordering and placement](middleware-ordering.md).

Post-M6 Wave 1 adds route groups, route-agnostic middleware, typed header and
cookie inputs, wire-name overrides, richer validation, response helpers, error
hooks, and test helpers. The `validation` feature enables `pattern`, `format`,
and nested `garde` body validation; the `testing` feature enables
`TestClient`/`TestServer`.

Post-M6 Wave 2 adds opt-in `static-files`, `cookies`, `sessions`, `csrf`,
`auth`, `security`, `rate-limit`, and `sse` features. They are independent
features and are absent from the default request path.

Post-M6 Wave 3 adds opt-in `openapi`, `metrics`, `health`, and `otel`
features, plus additive manifest v2 metadata and route summary/tag metadata.

Post-M6 Wave 4 adds opt-in streaming request bodies and streaming gzip
compression through server/compression configuration, plus the optional
`multipart` and `websocket` features and cooperative cancellation tokens.

Post-M6 Wave 5 adds the opt-in `batteries` meta-feature, the `keldstone` CLI and
starter templates, and the `keldstone-sqlx`/`keldstone-templates` integration
crates. The follow-up adds manifest-v2 client consumption, OpenAPI auth/group
metadata, a full-stack starter, Redis stores, request tracing spans, and
managed WebSocket/multipart helpers; see
[ADR 0019](adr/0019-wave5-follow-up-hardening.md). Server-side HTTP/3 over QUIC
is available behind the optional `http3` feature; see
[ADR 0020](adr/0020-http3-over-quic.md).

Core expansion adds a safe route catalog and named-route URL rendering,
`serve_metrics` and route-template tracing labels, typed WebSocket routes with
manifest v5 and generated clients, typed NDJSON streaming request bodies behind
`streaming-input`, and CSRF form tokens; see ADRs 0043–0046. The optional
[developer panel](panel.md) (ADR 0047) builds its route explorer and request
tester on that catalog without joining the core dependency graph.

## Quick start

```rust
use keldstone::{App, Ctx, Json, Input, JsonSchema, ProblemDetails};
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

# async fn build() -> Result<(), keldstone::RouteError> {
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
  Implicit HEAD responses carry the GET representation headers (including
  `Content-Length`, `Content-Encoding`, and `Vary`) without a body. OPTIONS is
  generated with an `Allow` header unless an OPTIONS route is registered.
  Server-wide `OPTIONS *` returns the union of registered methods.
- A path match with an unsupported method returns 405 with `Allow`. `Allow`
  lists are sorted, include implicit HEAD for GET, and include OPTIONS.
- Registering the same method twice at the same structural path returns
  `RouteError::Conflict`. Invalid patterns and contract/path mismatches are
  also registration errors.

### Route groups

Use `App::group(prefix, configure)` to register routes under a prefix:

```rust
let mut app = App::new(());
app.group("/api", |api| {
    api.layer(ApiAuth::new());
    api.get("/users/{id}").input::<GetUser>().handle(get_user)?;
    api.group("/v1", |v1| {
        v1.get("/ping").input::<()>().handle(ping)?;
        Ok(())
    })?;
    Ok(())
})?;
```

Group prefixes nest and are flattened into the full route pattern at
registration. Prefixes must start with `/`, cannot end with `/` unless exactly
`/`, and cannot contain catch-all parameters. Group middleware applies to
matched endpoints registered after the layer call, including an implicit HEAD
for a GET route, but not to automatic OPTIONS, 404, or 405 responses.

Set an optional route name with `.name("...")` on a route builder. Registered
metadata is available from `App::route_metadata()` and to group middleware
through `RequestContext::route()`.

## Input contracts

`#[derive(Input)]` implements `Input` for a named-field struct. Every field
must have exactly one of:

- `#[input(path)]` — parse one path parameter with the field's name;
- `#[input(query)]` — parse query values with the field's name;
- `#[input(header)]` or `#[input(header = "wire-name")]` — parse one request
  header, matched case-insensitively;
- `#[input(cookie)]` or `#[input(cookie = "wire-name")]` — parse one cookie,
  matched case-sensitively;
- `#[input(body)]` — deserialize the one JSON request body.

At most one body field is allowed. Generics, enums, tuple structs, and unit
structs are not supported. Field names are wire names. Use `rename = "..."`
on path, query, body, header, or cookie fields to override the wire name:

```rust
# use keldstone::Input;
#[derive(Input)]
struct RequestInput {
    #[input(path, rename = "id")]
    item_id: u32,
    #[input(query, rename = "q")]
    search: Option<String>,
    #[input(header = "x-request-id")]
    request_id: Option<String>,
    #[input(cookie = "session")]
    session: Option<String>,
}
```

Header and cookie fields use the same scalar, `Option<T>`, and `Vec<T>` rules
as query fields. Missing, duplicate, and invalid values point at
`#/headers/<name>` or `#/cookies/<name>`.

Path, query, header, and cookie attributes can carry scalar constraints:

```rust
# use keldstone::Input;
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
    #[input(query, in = ["small", "large"])]
    size: Option<String>,
}
```

- `min` and `max` apply to numeric path, query, header, and cookie fields and
  their `Option<T>`
  forms. Integer bounds compare exactly for integer fields; floating-point
  bounds are compared as `f64`.
- `min_len` and `max_len` apply to `String` (Unicode scalar count) and `Vec<T>`
  (element count), including `Option<T>` forms. Query arrays count repeated
  values.
- `in = ["a", "b"]` accepts only the listed string values for present
  `String`/`Option<String>`/`Vec<String>` fields.
- With the optional `validation` feature, `pattern = "..."` (regular
  expression), `format = "email" | "uuid" | "ip" | "ipv4" | "ipv6"`, and
  `#[input(body, validate)]` for `garde` validation of the body type are
  available. `garde` is re-exported as `keldstone::validation::garde`.
- Unsupported type/constraint combinations fail at compile time. Body fields
  do not accept scalar constraint attributes; shape and conversion rules for
  JSON bodies come from `serde` and the `JsonSchema` contract, with optional
  `garde` validation.
- Constraint violations use the stable issue codes `minimum`, `maximum`,
  `min_length`, `max_length`, `enum`, `pattern`, and `format` with the normal
  field pointer. `garde` issues use code `invalid` below `#/body`.
- Scalar constraints are encoded in manifest version 2 and reproduced by
  generated v2 clients as client-side checks. Manifest version 1 omits them,
  and the Rust server remains authoritative.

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

Header lookup scans the borrowed request header view without building a
header map. Cookie lookup uses the `cookie` parser. Header names are matched
case-insensitively; cookie names are case-sensitive.

The body field is decoded with `serde` from JSON. A route with a body field
requires `Content-Type: application/json` or a `+json` subtype; otherwise it
returns 415. Body errors use pointers below `#/body`, for example
`#/body/user/name`, and codes `missing`, `invalid_json`, or `invalid_value`.
With `#[input(body, validate)]` under the `validation` feature, `garde`
validation runs after deserialization and reports `invalid` issues at JSON
pointers below `#/body`.

### XML, YAML, and MessagePack bodies

Three independent opt-in features extend typed bodies beyond JSON and forms:

```toml
keldstone = { version = "1.5.2", features = ["xml", "yaml", "messagepack"] }
```

```rust
#[derive(Input)]
struct XmlInput {
    #[input(body, format = "xml")]
    payload: Payload,
}

#[derive(Input)]
struct YamlInput {
    #[input(body, format = "yaml")]
    payload: Payload,
}

#[derive(Input)]
struct MessagePackInput {
    #[input(body, format = "messagepack")] // `msgpack` is also accepted
    payload: Payload,
}
```

The accepted request media types are:

- XML: `application/xml`, `text/xml`, and `application/*+xml`;
- YAML: `application/yaml`, `text/yaml`, and `application/x-yaml`;
- MessagePack: `application/msgpack` and `application/x-msgpack`.

Decoding uses `quick-xml`, the maintained YAML organization's `yaml_serde`, and
`rmp-serde`; no format parser is hand-written. XML bodies must be UTF-8, are
limited to 64 levels of nesting, and reject `<!DOCTYPE`/`<!ENTITY`
declarations; the parser resolves only predefined XML entities. MessagePack
decoding uses a 64-level depth limit and rejects trailing bytes. YAML uses the
parser's bounded nesting. All three remain bounded by the engine's
`ServerConfig::limits.max_body_bytes` and return `#/body` validation issues on
malformed input. Request body format features are independent opt-ins, not part
of `batteries`.

Response wrappers mirror the request formats:

```rust
use keldstone::{MessagePack, Xml, Yaml};

async fn xml_response(ctx: Ctx<XmlInput, ()>) -> Xml<Payload> {
    Xml(ctx.payload.clone())
}

async fn yaml_response(ctx: Ctx<YamlInput, ()>) -> Yaml<Payload> {
    Yaml(ctx.payload.clone())
}

async fn messagepack_response(ctx: Ctx<MessagePackInput, ()>) -> MessagePack<Payload> {
    MessagePack(ctx.payload.clone())
}
```

They emit `application/xml`, `application/yaml`, and `application/msgpack`
respectively, require `Serialize + JsonSchema`, and contribute their media type
to OpenAPI. MessagePack responses use named (string-keyed) maps. XML response
root names follow `quick-xml`'s serde convention. OpenAPI still describes body
schemas with JSON Schema; client generation does not support these formats, so
manifest v1/v2/v3 export rejects routes using them or returning non-JSON
wrappers.

Typed multipart forms can combine a serde-decoded text body with file fields:

```rust
use keldstone::{Ctx, Input, Upload};

#[derive(Input)]
struct UploadInput {
    #[input(body, format = "multipart")]
    metadata: Metadata,
    #[input(file)]
    avatar: Upload,
    #[input(file = "attachments")]
    attachments: Vec<Upload>,
}
```

File fields are top-level input fields; the body field remains the serde
object for text fields. A file-only input may omit the body field. The typed
form parser uses bounded `MultipartLimits` and spools large files to temporary
files; configure it with `App::with_multipart_limits`. Singular fields reject
duplicate file parts, absent optional/vector fields are accepted, unknown file
parts are ignored after limit enforcement, and `Upload` clones keep spooled
files alive until the last handle is dropped. Nested file fields inside a serde
body struct are not supported. Manifest v3 exports file fields, OpenAPI maps
them to binary string properties, and generated v3 clients accept `Blob`
values in multipart bodies.
Validation issues from all contract fields are collected in declaration order;
scalar path/query/header/cookie fields contribute at most one issue each, while
nested body validation may contribute several. A malformed path/query encoding
aborts before field decoding with the `#/path` or `#/query` issue.

Validation failures and framework errors use RFC 9457 Problem Details with
`application/problem+json`. Validation problems include an `errors` array whose
entries have `pointer`, `code`, and `message`.

`ProblemDetails` offers canonical shorthand constructors for common statuses
(`bad_request`, `unauthorized`, `forbidden`, `not_found`, `method_not_allowed`,
`request_timeout`, `conflict`, `payload_too_large`, `unsupported_media_type`,
`unprocessable_entity`, `too_many_requests`, `internal`, `bad_gateway`,
`service_unavailable`, and `gateway_timeout`). Each sets the canonical status
and title and takes safe client-facing detail text; do not pass secrets,
request bodies, or raw internal errors. Use `validation` plus `with_errors` for
field-level issues.

## Handlers and context

Handlers are async functions or closures shaped as
`Fn(Ctx<C, S>) -> Fut`. The returned future must be owned and `'static`, so it
may not borrow from the handler value.

`Ctx<C, S>` contains:

- `input: C` and `Deref<Target = C>`;
- application state through `state()`;
- `method()`, `version()`, and `peer_addr()`;
- typed request `extensions()` and `extensions_mut()`;
- an optionally captured `raw_request()`;
- `into_parts()`, which returns an owned `CtxParts<C, S>` with public `input`,
  `state` (`Arc<S>`), `method`, `version`, `peer_addr`, `extensions`, and
  `raw_request` fields.

`CtxParts` supports borrow-free destructuring in handlers, so taking the input
does not prevent borrowing or moving state, extensions, and the raw request:

```rust
use keldstone::{Ctx, CtxParts};

async fn profile(ctx: Ctx<(), ()>) {
    let CtxParts { input: (), state, method, extensions, .. } = ctx.into_parts();
    let _ = (state, method, extensions);
}
```

Typed extension access is available directly on `Ctx`: `extension::<T>()`
returns `Option<&T>`, while `require_ext::<T>()` and
`require_ext_cloned::<T>()` return a safe `500 Internal Server Error` Problem
Details with a generic detail when the extension is missing. A missing
extension normally means a guard, layer, or middleware did not run, so the
default response does not disclose extension values or internal type names.
When absence is a client error (for example a missing authentication
extension), use `require_ext_or::<T>(status, detail)` to choose the status and
a safe detail string. `CtxParts` is exported as `keldstone::CtxParts` and from
the prelude alongside `Ctx`.

Raw route contexts expose `RawCtx::extensions()` and
`RawCtx::extensions_mut()` as well, so built-in request ids, the effective
`RequestAuthority`, and application extension values are available to raw
handlers.

Use `keldstone::host` for host decisions instead of re-reading `Host` in a
handler: `effective_authority`, `request_host`, `is_loopback_host`, and
`origin_matches_authority` prefer the parser-selected `RequestAuthority` and
only fall back to `Host` when no authority was supplied. Same-origin checks use
raw authorities so `localhost` and `localhost.` remain distinct.

Success responses can return:

- `Json<T>` — 200 JSON; `T` must also implement `JsonSchema`;
- `Created<T>` — 201 JSON; `T` must also implement `JsonSchema`;
- `Xml<T>` (feature `xml`), `Yaml<T>` (feature `yaml`), and `MessagePack<T>`
  (feature `messagepack`) — 200 responses in the corresponding format;
- `NoContent` — 204 with no body;
- `Text<T>` — 200 plain text (`text/plain; charset=utf-8`);
- `Html<T>` — 200 HTML (`text/html; charset=utf-8`);
- `Bytes<T>` — 200 bytes (`application/octet-stream`);
- `Redirect` — a redirect with a validated `Location` header; `Redirect::to`
  uses 303, with `found`, `see_other`, `temporary`, `permanent`, and
  `with_status` for explicit statuses;
- a raw engine `Response` for custom headers, status, and streaming;
- `ProblemDetails` or `Result<R, E>` where both sides implement
  `IntoResponse`.

Serialization failure becomes a 500 Problem Details response. Outputs are
trusted application data and are not revalidated on the request path. Raw
responses opt out of generated client response metadata; custom response
wrappers opt out unless they implement `IntoResponse::contract`.

### Error reporting

`App::with_error_hook` registers a synchronous callback that receives an owned
`ErrorContext` (method, raw path, final status, and resolved request id) after
CORS, compression, request-id, and tracing processing. It runs for every 4xx
and 5xx response, including validation failures, panic responses, and timeout
responses. A panic in the hook is caught and ignored.

### Fallback, method-not-allowed, and status handlers

`App::fallback` and `App::method_not_allowed` accept raw handlers for unmatched
paths and unsupported methods. App-level middleware wraps these responses, and
the framework preserves the computed `Allow` header on 405 responses. The
method list is available through the `AllowedMethods` request extension:

```rust
use keldstone::http::StatusCode;
use keldstone::{AllowedMethods, App, RawCtx, Response};

let app = App::new(())
    .fallback(|_ctx: RawCtx<()>| async move {
        Response::full(StatusCode::NOT_FOUND, "custom not found")
    })
    .method_not_allowed(|ctx: RawCtx<()>| async move {
        let allowed = ctx
            .extensions()
            .get::<AllowedMethods>()
            .map(|methods| methods.methods().len())
            .unwrap_or(0);
        Response::full(StatusCode::METHOD_NOT_ALLOWED, format!("{allowed} methods"))
    });
```

`App::with_status_handler(status, handler)` replaces the final response for one
status. It runs after routing, handlers, fallback handlers, timeouts, and panic
recovery but before CORS, compression, request IDs, metrics, tracing, and the
error hook. `StatusContext` exposes request metadata (including the routing
authority through `StatusContext::authority`), application state, and the owned
original response; request bodies are not copied into it. A returned status is
not handled recursively, and a panic in a status handler becomes a 500 Problem
Details response. If both a fallback and a status handler match the same final
status, the status handler runs last. Group-scoped fallback handlers and status
handlers are not provided.

### Typed error contracts and development diagnostics

Error types can declare Problem Details metadata with `#[derive(keldstone::ApiError)]`
and attach it explicitly with `.errors::<E>()` on a typed route. The metadata
appears in the route catalog, OpenAPI per-status responses, and manifest v6.
The derive covers unit variants/structs with static metadata; implement
`ApiError` and `IntoResponse` manually for dynamic details.

The optional `dev-errors` feature installs loopback-first HTML diagnostics for
common 4xx/5xx responses via `App::with_dev_error_page(DevErrorPage::new())`
(call after routes). JSON requests, non-loopback peers, and production responses
keep the normal Problem Details body. Loopback mode also requires a loopback
effective authority (`localhost` or a loopback IP literal) to resist DNS
rebinding; the parser-selected authority is used for HTTP/2, HTTP/3, and
HTTP/1 absolute-form requests.
`DevErrorPage::allow_remote()` is an explicit opt-in; pair it with
`DevErrorPage::allowed_hosts(...)` when remote access is intentional. A local
reverse proxy can make remote traffic appear to come from a loopback peer, so do
not expose the page through an untrusted proxy. HTML diagnostics are sent with
`Cache-Control: no-store` and `X-Content-Type-Options: nosniff`. Custom status
handlers run first; a handler returning `text/html` is preserved instead of being
wrapped. `Keldstone` never includes request bodies, secrets, or stack traces in
the development page.

Route builders record source locations for the route catalog and `explain`.
`.deprecated()` and `.sunset(...)` mark lifecycle metadata; matching responses
receive `Deprecation: true` and `Sunset` headers, and OpenAPI/manifest v6 carry
the metadata. The guard/layer names attached through `.guard_named()` and
`.layer_named()` are diagnostic labels only. Route-scoped `.middleware(...)`
attachments are also recorded by type name for route metadata and the route
catalog; application/group middleware remain outside that per-route list.

`keldstone explain METHOD PATH` reads the route catalog and prints contract,
error, guard/layer/middleware, and matching diagnostics. `keldstone contract diff` compares
OpenAPI/manifest pairs, and `keldstone check` composes common local and CI checks.

### Testing

The optional `testing` feature adds `keldstone::testing::TestClient` and
`TestServer`. `TestClient` runs requests through the full application pipeline
in-process and collects buffered or streaming response bodies. `TestServer`
binds `127.0.0.1:0`, starts the real server, exposes its address/base URL, and
supports graceful shutdown. See the `testing` examples in the integration test
suite for the request builder and response assertions.

```rust
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let client = app.test_client();
let response = client
    .get("/users/42")
    .header("x-request-id", "test-1")
    .send()
    .await?;
assert_eq!(response.status(), http::StatusCode::OK);
# Ok(())
# }
```

Both `TestClient` and the production `InProcessClient` have an opt-in bounded
cookie jar (`with_cookie_jar` / `with_cookie_jar_capacity`, plus `with_clock`
for expiry and request `scheme` for `Secure` matching). The jar implements
host/domain, path, secure, expiry, replacement, and deletion semantics but
intentionally omits a public-suffix database and browser `SameSite`/`HttpOnly`
enforcement; it is disabled by default.

`TestResponse` header lookup remains case-insensitive and adds `header_str`
(the first UTF-8 value), `header_values` (all raw values in response order),
and `header_strs` (all UTF-8 values). `keldstone_testkit::RecordedRequest`
provides matching `header`, `header_str`, `header_values`, `header_strs`, and
`header_contains` helpers; they accept `&str` and owned `String` names.

With `testing` and `websocket` enabled, `TestServer::connect_ws` and
`connect_ws_with_headers` perform the HTTP upgrade handshake and return a typed
`TestWebSocket`. `send_text`/`send_json`, `next_text`/`next_json`, `close`, and
handshake status/header accessors keep tests free of direct
`tokio-tungstenite` usage and hand-written upgrade headers. `into_inner()` is
the raw escape hatch.

With `testing` enabled, `TestServer::connect_sse` and
`connect_sse_with_headers` send a real HTTP/1.1 GET and return a `TestSseStream`
that implements `Stream` and exposes `next_event()`. It decodes chunked,
fixed-length, and close-delimited framing, parses `event`, `id`, `data`, and
`retry` fields across arbitrary network chunk boundaries, ignores
comments/keep-alives, and yields `None` when the server closes the stream. The
SSE helper needs no new client dependency and does not require the `sse`
feature; enable `sse` to serve `Sse` responses from handlers.

```rust
# async fn example(server: keldstone::testing::TestServer) -> Result<(), Box<dyn std::error::Error>> {
let mut events = server.connect_sse("/events").await?;
while let Some(event) = events.next_event().await {
    println!("{}", event?.data());
}
# Ok(())
# }
```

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

Routes can also carry documentation metadata:

```rust
app.get("/users/{id}")
    .input::<GetUser>()
    .name("get_user")
    .summary("Get one user")
    .description("Returns a user by id.")
    .tags(["users", "read"])
    .handle(get_user)?;
```

`RouteMetadata` exposes the name, summary, description, tags, route kind,
operation id, and request-streaming flag. Typed route builders accept
`.summary(...)`, `.description(...)`, `.tag(...)`, and `.tags(...)`. Groups also
accept `.tag(...)` and `.tags(...)` before routes are registered; nested groups
inherit the group tags.

`App::route_catalog()` returns a deterministic, safe snapshot of every route
(typed, raw, and WebSocket). Contract lowering is per route, so an unsupported
schema is reported as that route's `contract_error` instead of failing the
whole catalog. `App::url_for("get_user", [("id", "42")])` renders named routes;
normal path values are percent-encoded, catch-all values preserve `/` with each
segment encoded, and unknown/ambiguous/missing/extra parameters are errors.
Query strings remain caller-owned.

#### Developer panel

The optional `keldstone-panel` companion crate mounts an embedded development
dashboard after route registration:

```rust
use keldstone_panel::Panel;

Panel::new().mount(&mut app, "/_keldstone")?;
```

It lists routes and schemas from `App::route_catalog()`, sends test requests
directly from the browser to the same origin, displays streaming responses,
and exports manifest v5/OpenAPI snapshots. It is loopback-only by default,
never proxies requests, and has no core default dependencies. See the
[developer panel guide](panel.md) for access control, CSP with
`SecurityHeaders`, and browser limitations.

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
# use keldstone::{Ctx, ProblemDetails};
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

## Middleware and layers

There are two middleware traits, with three attachment scopes:

See [middleware ordering and placement](middleware-ordering.md) for the compact
decision table, the auth/API-key/organization-context placement rules, and
common ordering failures.

- `Middleware<S>` is route-agnostic and runs before input extraction. Register
  it with `App::layer` or `Group::layer`, or scope it to one route with
  `RouteBuilder::middleware` / `TypedRouteBuilder::middleware`.
- Route-scoped `Middleware<S>` runs after app/group middleware and before input
  extraction. This is the short-circuit point for middleware such as
  idempotency or rate limiting.
- `Layer<C, S>` is typed and runs after input extraction around the
  guard-and-handler pipeline.

### Route-agnostic middleware

```rust
use keldstone::{Middleware, NextHttp, RequestContext, ResponseFuture};

struct Marker;

impl<S> Middleware<S> for Marker
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let mut response = next.run(ctx).await;
            // add or inspect headers here
            response
        })
    }
}
```

The context carries the semantic request, shared state, typed extensions, and
optional matched route metadata (`RouteInfo` with template and name). App-level
middleware wraps CORS preflight, routing, unmatched routes, automatic OPTIONS,
and 405 responses. Group middleware wraps matched group endpoints, including
implicit HEAD for a GET route, but not automatic OPTIONS, 404, or 405. Route
middleware applies only to that route and its implicit HEAD route.

```rust
app.post("/payments")
    .middleware(Idempotency::new(IdempotencyConfig::new()))
    .handle(create_payment)?;
```

Idempotency claims use a versioned SHA-256 of the namespace, scope, and
`Idempotency-Key`, so colons in those values cannot alias another scope or
key. If the request future is dropped before the handler completes, the
pending claim remains until `in_progress_ttl` elapses. Set
`IdempotencyConfig::abort_on_cancel(true)` to release it with a best-effort
asynchronous `abort` on the current Tokio runtime. The lease-deadline check
and asynchronous abort are not atomic, so enable this only when handlers stop
work when their future is cancelled and a rare cleanup race after lease expiry
is acceptable.

Middleware runs in registration order, with the first layer outermost.
Calling `next.run(ctx)` continues; not calling it short-circuits. Extensions
inserted before `next.run` are visible to inner middleware, group/route
middleware, input extraction, guards, and the handler.

### Typed layers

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

The request pipeline order is:

1. request-id resolution;
2. app-level middleware, outermost to innermost (wrapping preflight/routing);
3. CORS preflight handling;
4. route matching;
5. group middleware, outermost to innermost;
6. route middleware, outermost to innermost;
7. input extraction and validation;
8. typed route layers, outermost to innermost;
9. guards, in registration order;
10. handler;
11. CORS response headers, compression, request-id response headers, tracing,
    and the error hook.

The handler timeout and panic boundary cover app/group/route middleware, input
decoding, typed layers, guards, and the handler. They do not cover response
streaming or final response writing.

## Built-in application layers

Built-ins are configured on the app before serving. Each configuration
consumes and returns the app:

```rust
use keldstone::{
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
  The resolved id is also recorded in the tracing span/event when tracing is
  enabled.
  Response headers are applied to every response, including routing errors and
  CORS preflights.
- **CORS:** `OPTIONS` requests with `Origin` and
  `Access-Control-Request-Method` are handled before routing and receive `204`.
  Allowed preflights carry the configured grant headers. Disallowed preflights
  also receive `204` but no grant headers, so browsers do not proceed. Actual
  requests with a disallowed `Origin` are served without CORS headers. The
  policy supports exact origins or `permissive()` wildcard origin, allowed
  methods, restricted or any requested headers, exposed headers, credentials,
  and `Max-Age`. Credentialed CORS requires an exact origin allowlist: the
  wildcard policy grants no origins while credentials are enabled, and
  `Origin: null` is rejected in credentialed mode (even if listed). Without
  credentials, the wildcard policy emits `*`.
- **Compression:** gzip for complete buffered responses with a compressible
  media type, at least `min_size` bytes, no existing `Content-Encoding`, and an
  `Accept-Encoding` value that accepts gzip. `Vary: Accept-Encoding` is added
  to eligible responses. Streaming bodies pass through unchanged. Compression
  runs synchronously on the request task. Responses with `206 Partial Content`
  or a `Content-Range` field are never compressed, because re-encoding a range
  would invalidate its byte positions. Adding a content coding weakens a strong
  `ETag` to `W/...` so caches do not compare the compressed and identity bytes
  as identical.
- **Tracing:** opens a `keldstone.request` span with `method`, `path`, optional
  `request_id`, and records `status` and `latency_ms`; it also emits one
  `tracing` info completion event with the same fields. Install a subscriber
  to collect spans/events. A `tracing-opentelemetry` layer can bridge the
  spans to OpenTelemetry; no SDK or exporter is bundled. The default is
  disabled.
- **Content negotiation:** enable `with_content_negotiation()` to insert an
  `Accepted` extension containing the parsed `Accept` and `Content-Type`
  headers. `Accepted::best_of(&[MediaType])` evaluates q-values, wildcards, and
  specificity and returns the preferred available type; `vary_accept` adds
  `Vary: Accept`, and `not_acceptable()` builds a 406 Problem Details response.
  Route builders add `.produces(...)` and `.consumes(...)` for route-scoped
  constraints: incompatible `Accept` values receive 406, body-bearing requests
  with an incompatible or missing `Content-Type` receive 415, matching routes
  add `Vary: Accept`, and the route-scoped `Accepted` extension is inserted even
  without app-wide negotiation. Handlers remain responsible for selecting the
  actual representation from `Accepted`; multiple response variants are not
  generated automatically.

With all built-ins disabled, the default typed path remains allocation-free
apart from the erased handler future. Enabling a built-in opts into the
allocations and CPU work it needs. Built-ins run at the application boundary
around the route pipeline. User-defined app middleware wraps CORS preflight
and route dispatch but runs inside the built-in response shaping stage.

### Request limits

Enable `request-limits` to use the opt-in load-shedding wrappers:

```rust
use std::time::Duration;
use keldstone::{App, BodyLimit, ConcurrencyLimit, Timeout};

let mut app = App::new(())
    .layer(ConcurrencyLimit::new(64).queue_timeout(Duration::from_millis(50)))
    .layer(BodyLimit::new(2 * 1024 * 1024));
app.get("/slow")
    .input::<()>()
    .layer(Timeout::new(Duration::from_secs(5)))
    .handle(slow)?;
```

- `ConcurrencyLimit` acquires a shared permit around the inner pipeline and
  returns 503 Problem Details with `Retry-After: 1` when none is available.
  `queue_timeout` waits briefly for a permit instead of rejecting immediately.
  It implements both app/group `Middleware` and route `Layer`.
- `Timeout` wraps the inner pipeline in a request timeout, returns 504 Problem
  Details, and cancels a cooperative `CancellationToken` extension when
  present. The app's global handler budget still applies outside route
  middleware. It implements both middleware tiers.
- `BodyLimit` rejects requests whose declared `Content-Length` or buffered body
  exceeds the byte limit with 413 Problem Details. It implements app/group
  middleware (typed route layers no longer carry the full request body). For
  streamed request bodies it installs a per-body byte budget, so a chunked or
  HTTP/2/HTTP/3 stream without `Content-Length` fails with
  `RequestBodyError::TooLarge` once the budget is crossed; propagate that error
  from the raw handler and it becomes a 413 Problem Details response. The engine's
  global `ServerConfig::limits.max_body_bytes` remains the pre-read guard and
  hard outer bound.

## Web batteries

### Static files

Enable `static-files` and mount a canonicalized directory through the app or a
route group:

```rust
use keldstone::{App, StaticFiles};

let mut app = App::new(());
app.serve_static(
    "/assets",
    StaticFiles::new("public")?.spa_fallback(true),
)?;
```

`serve_static` registers an exact-prefix route and a `{*path}` catch-all
route. More specific API routes retain router priority over a root static
mount. The handler supports GET/HEAD, strong ETags, Last-Modified,
`If-None-Match`, `If-Modified-Since`, single and multiple byte ranges
(`206`/`416`), `If-Range`, index files, SPA fallback, `.br`/`.gz` precompressed
siblings selected by `Accept-Encoding`, cache headers, MIME types, and
`nosniff`. Path traversal, parent components, root escapes, and symlinks
resolving outside the configured root are rejected.

Ranges apply only to the identity representation. When a precompressed
`.br`/`.gz` sibling is selected, `Range` is ignored and the complete encoded
representation is served; a `multipart/byteranges` container is never labeled
with the variant's `Content-Encoding`.

The service sets a default `Cache-Control: public, max-age=0, must-revalidate`;
use `StaticFiles::cache_control(...)`, `precompressed(...)`, and
`index(...)` to customize it. Multiple satisfiable ranges produce a
`multipart/byteranges` response, coalescing unsatisfiable ranges; a header with
more than 16 ranges or malformed syntax is ignored as a full response.
`If-Range` honors a matching strong ETag or Last-Modified date and otherwise
serves the full representation.

`StaticFiles::directory_listing(true)` enables an escaped HTML listing when no
index file exists. Listing URLs redirect (`308`) to a trailing slash, entries
that resolve outside the root (including symlinks) are omitted, names are
percent-encoded in links and HTML-escaped in text, and `HEAD` returns headers
only with the same `Content-Length`, `Content-Encoding`, `Vary`, and cache
headers as `GET`.

### Cookies and sessions

Enable `cookies` for a request-scoped jar:

```rust
use keldstone::cookies::{Cookie, CookieManager};
use keldstone::{App, Ctx, Text};

async fn handler(ctx: Ctx<(), ()>) -> Text<String> {
    let jar = ctx.extensions().get::<keldstone::cookies::CookieJar>().unwrap();
    jar.add(Cookie::new("theme", "dark"));
    Text(jar.get("theme").unwrap().value().to_owned())
}

let app = App::new(()).layer(CookieManager::new());
```

`CookieJar` reads incoming cookies and records outgoing changes as
`Set-Cookie` response headers. Add a signing key with
`CookieManager::new().with_signing_key(key)` and use `add_signed`/`get_signed`
for signed cookies. `keldstone::cookies` re-exports `Cookie`, `Key`, and
`SameSite`. When a cookie name appears more than once in a request, the first
occurrence wins (browsers order the most specific path first), so later
duplicates cannot override a session or signed cookie. Contract cookie
extraction for scalar fields still rejects duplicate values.

Enable `private-cookies` for authenticated encryption through the maintained
`cookie` crate's AES-256-GCM support. Use a separate encryption key:
`CookieManager::new().with_private_key(key)`; `add_private`/`get_private`
encrypt and decrypt values, while plaintext values never appear in
`Set-Cookie`. Add `with_previous_private_key(key)` to rotate keys: a cookie
verified with a previous key is re-encrypted with the current key and reissued.
Signing and encryption keys are separate builder inputs so they can be rotated
independently.

Enable `sessions` (which implies `cookies`) for server-side sessions:

```rust
use keldstone::sessions::{Key, MemorySessionStore, Sessions};
use keldstone::{App, Ctx, NoContent};

let key = Key::from(&[9u8; 64]); // provide a real secret in production
let mut app = App::new(()).layer(
    Sessions::new(MemorySessionStore::new(), key)
        .cookie_name("sid")
        .secure(true)
        .ttl(std::time::Duration::from_secs(3600)),
);
```

Handlers read the request-scoped `Session` extension and use typed `get`/`set`,
`remove`, `clear`, or `destroy`. Sessions are lazy: a new cookie and store
record are written only when data is changed. The memory store is bounded and
evicts expired/oldest entries; implement `SessionStore` for shared stores or
use the opt-in `keldstone-redis` crate's `RedisSessionStore` or `keldstone-sqlx`'s
`SqlxSessionStore` (fixed `keldstone_sessions` table, transactional save).
Session cookies default to `HttpOnly`, `SameSite=Lax`, `Path=/`, `Secure`, and
a 24-hour absolute TTL, all configurable on `Sessions`.

Enable `csrf` and register `Sessions` outside `Csrf`:

```rust
let app = App::new(()).layer(sessions).layer(keldstone::Csrf::new());
```

Safe methods expose `CsrfToken` in extensions. Unsafe methods require the
`x-csrf-token` header (configurable with `Csrf::header_name`) and return 403
Problem Details when the session token is missing or invalid.

For classic HTML forms, `.form_field("_csrf")` also accepts the token from a
buffered `application/x-www-form-urlencoded` body:

```rust
let app = App::new(())
    .layer(sessions)
    .layer(keldstone::Csrf::new().form_field("_csrf").max_form_bytes(64 * 1024));
```

The form body is parsed without being consumed. If the configured header is
present it takes precedence; multipart, streaming, oversized, or non-URL-
encoded bodies require a valid header.

Enable `flash` and register `Sessions` outside `Flash`:

```rust
let app = App::new(())
    .layer(sessions)
    .layer(keldstone::Flash::new().max_messages(8).max_message_bytes(4096));
```

Handlers read incoming messages from the request-scoped `FlashMessages`
extension and queue outgoing messages with `push`:

```rust
async fn save(ctx: keldstone::Ctx<(), ()>) -> keldstone::NoContent {
    ctx.extensions()
        .get::<keldstone::FlashMessages>()
        .unwrap()
        .push("saved")
        .unwrap();
    keldstone::NoContent
}
```

Flash messages are strings stored under the reserved session key
`__keldstone_flash`. Incoming messages are removed from the session before the
handler runs, so the next request sees them once; messages pushed during the
request are written back after the inner pipeline completes. Defaults are 8
messages and 4096 bytes per message per direction; pushes beyond the bounds
return `FlashError`, and incoming values outside the bounds are dropped.
`Flash` requires `Sessions` to be registered outside it; without a session it
returns a 500 Problem Details response.

### Authentication extractors

Enable `auth` to use `BearerToken`, `BasicCredentials`, or `ApiKey` as typed
header/query fields:

```rust
use keldstone::{Ctx, Input};
use keldstone::auth::BearerToken;

#[derive(Input)]
struct Auth {
    #[input(header = "authorization")]
    token: BearerToken,
}

async fn me(ctx: Ctx<Auth, ()>) -> keldstone::Text<String> {
    keldstone::Text(ctx.token.token().to_owned())
}
```

Basic credentials decode base64 and split on the first colon. API keys reject
empty values. Debug formatting redacts secrets. Insert an application user
object into extensions from a guard or middleware when a principal is needed.
Canonical `BearerToken`, `BasicCredentials`, and `ApiKey` header/query/cookie
fields also produce OpenAPI security schemes and operation requirements when
`openapi` is enabled.

### Security headers and trusted proxies

Enable `security` and attach the middleware:

```rust
let app = App::new(())
    .layer(keldstone::TrustedProxies::loopback())
    .layer(keldstone::SecurityHeaders::new());
```

`SecurityHeaders` sets a restrictive CSP, HSTS (only for HTTPS or a trusted
`X-Forwarded-Proto: https`), `nosniff`, `X-Frame-Options: DENY`,
`Referrer-Policy: no-referrer`, Permissions-Policy, and COOP by default.
Builders can replace or disable policies and add custom headers.

For per-response sensitive data, `Response::apply_sensitive_headers()` sets
`Cache-Control: no-store`, `Pragma: no-cache`, and
`X-Content-Type-Options: nosniff`; `apply_no_store_nosniff()` is available for
responses that need the same cache and sniffing policy without `Pragma`.

`TrustedProxies` trusts only the configured peer IPs (or loopback), parses
`X-Forwarded-For`/`X-Forwarded-Proto`, and inserts `ClientIp` and
`ForwardedScheme` extensions. The scheme follows the same right-to-left trust
selection as the client address, with the rightmost protocol used when the
forwarded chains differ in length. Invalid forwarded values are ignored.
IPv4-mapped IPv6 peers are canonicalized before trust checks. IPv4-mapped IPv6
CIDRs of `/96` or more specific are converted to the equivalent IPv4 network,
so `::ffff:127.0.0.0/104` matches both mapped and raw `127.0.0.1` peers;
broader IPv6 CIDRs remain IPv6-only and need explicit IPv4 entries.

### Rate limiting

Enable `rate-limit` and add the middleware after trusted-proxy processing:

```rust
let app = App::new(())
    .layer(keldstone::TrustedProxies::loopback())
    .layer(keldstone::RateLimit::new(100, std::time::Duration::from_secs(60)));
```

The default limiter is fixed-window and in-memory, with a bounded key map.
Keys use a configured header when present, otherwise trusted/peer client IP.
Responses carry `RateLimit-Limit`, `RateLimit-Remaining`, and `RateLimit-Reset`;
rejected requests return 429 Problem Details with `Retry-After`. Use
`key_header` for a per-API-key limit and `max_entries` (default memory store
only) to bound remembered keys.
`with_store` accepts an async `RateLimitStore` (for example
`keldstone_redis::RedisRateLimitStore`); store errors fail open.

### Server-Sent Events

Enable `sse` and return `Sse` from a handler:

```rust
use keldstone::{Sse, SseEvent};
use futures_util::stream;

async fn events(_ctx: keldstone::Ctx<(), ()>) -> Sse {
    Sse::new(stream::iter([
        Ok(SseEvent::data("hello").event("message")),
    ]))
    .keep_alive(std::time::Duration::from_secs(15))
}
```

Events format `event`, `id`, `retry`, and multi-line `data` fields. The response
uses `text/event-stream`, `Cache-Control: no-cache`, and
`X-Accel-Buffering: no`. Keep-alive comments emit only while the event stream
is idle and terminate when the event stream ends.

### Known-length streaming responses

For custom streaming responses with a known size, use
`Response::with_content_length`:

```rust
let response = keldstone::Response::new(
    http::StatusCode::OK,
    keldstone::ResponseBody::stream(my_stream),
)
.with_content_length(1234);
```

HTTP/1.1 then uses fixed-length framing and enforces the declared byte count;
HEAD advertises the length; HTTP/2 and HTTP/3 send the content-length header
while keeping the stream and reset the stream if the body exceeds or ends
before the declared count.

## API documentation and contracts

Enable `openapi` and build a document from the schema-bearing contract routes:

```rust
use keldstone::{OpenApiDocs, OpenApiInfo};

let api = app.openapi_with(
    OpenApiInfo::new("Users API", "1.0.0").description("Example API"),
)?;
app.get("/openapi.json").handle_raw(api.clone())?;
app.get("/docs").handle_raw(OpenApiDocs::new("/openapi.json"))?;
```

The document is OpenAPI 3.1 and includes path/query/header/cookie parameters
with constraints, typed request bodies and their media types, declared success responses, 400 and
default Problem Details responses, operation ids, summaries/descriptions, and
tags. Nested schema `$defs` are hoisted into `components.schemas` and
references are rewritten. Canonical auth extractors produce
`components.securitySchemes` and per-operation `security` requirements.
Group tags are inherited by routes and appear in the operation tags. Raw
routes, raw/text responses, and HEAD/OPTIONS routes are excluded.

`OpenApi` and `OpenApiDocs` implement `RawHandler`. The default docs page is a
self-contained viewer with no external assets; it fetches the configured JSON
URL and lists operations, parameters, tags, and responses. `App::openapi()`,
`openapi_with(...)`, and `openapi_json()` are also available for offline
generation.

`OpenApiDocs` also offers Scalar, ReDoc, and Swagger UI presets:

```rust
use keldstone::{OpenApiDocs, OpenApiUi};

app.get("/docs").handle_raw(OpenApiDocs::new("/openapi.json"))?;
app.get("/scalar").handle_raw(OpenApiDocs::scalar("/openapi.json"))?;
app.get("/redoc")
    .handle_raw(OpenApiDocs::redoc("/openapi.json"))?;
app.get("/swagger")
    .handle_raw(OpenApiDocs::swagger_ui("/openapi.json"))?;
app.get("/docs-custom").handle_raw(OpenApiDocs::with_ui(
    "/openapi.json",
    OpenApiUi::swagger_ui_with_assets(
        "https://static.example/swagger-ui.css",
        "https://static.example/swagger-ui.js",
    ),
))?;
```

The preset constructors use pinned major-version CDN URLs by default; the
`*_with_script`/`swagger_ui_with_assets`/`OpenApiUi::*_with_*` forms replace
them for self-hosting or air-gapped deployments. Scalar and ReDoc use an
external script with a declarative element; Swagger UI loads its stylesheet and
bundle and initializes with a small inline script. The self-contained viewer
also uses inline styles/script. URLs embedded in HTML attributes are escaped and
the Swagger JSON URL is escaped as a JavaScript string (`<` becomes `\u003c`).
Use `.script_integrity(...)` / `.style_integrity(...)` on `OpenApiDocs` to add
Subresource Integrity attributes (with `crossorigin="anonymous"`) for external
assets, and `.nonce(...)` to add a CSP nonce to generated script/style tags. The
deployment must supply the matching CSP source; the helper does not alter
`SecurityHeaders`.

The default `SecurityHeaders` CSP (`default-src 'none'`) blocks all of these
viewers. Serve the docs route with a dedicated policy, or set an app policy that
allows the required origins. Typical allowances are:

| Viewer | CSP allowances |
| --- | --- |
| Self-contained | `script-src 'unsafe-inline'`, `style-src 'unsafe-inline'`, `connect-src 'self'` |
| Scalar | `script-src <Scalar asset origin>` plus any styles/connections Scalar needs; `connect-src 'self'` for the spec |
| ReDoc | `script-src <ReDoc asset origin>`, `connect-src 'self'` (and styles/fonts as loaded by the bundle) |
| Swagger UI | `script-src <bundle origin> 'unsafe-inline'`, `style-src <stylesheet origin> 'unsafe-inline'`, `connect-src 'self'`, and `img-src` data/self if used |

Prefer self-hosting and pinning the asset URL in production, and use a docs-only
app or route-specific policy rather than weakening the CSP for the whole
application. The presets do not bundle upstream viewer assets.

The additive contract manifest v2 is available through
`App::contract_manifest_v2()` / `contract_manifest_v2_json()`. Version 2 adds
header/cookie fields, field constraints, and route summary/description/tags.
`App::contract_manifest()` remains manifest version 1 for compatibility.
`keldstone-client`/`keldstone-client-gen` consume versions 1, 2, and 3, and current
starters export v2 by default (`--manifest`); their `--manifest-v3` flag exports
version 3, and `keldstone client --manifest-v3` requests it. `App::contract_manifest_v3()`
adds multipart file field metadata; version 2 export rejects file-bearing routes
rather than dropping them.

## Observability and health

Enable `metrics`, create a registry, attach it to the app, and expose the
Prometheus text handler:

```rust
use keldstone::Metrics;

let metrics = Metrics::new();
let mut app = App::new(()).with_metrics(metrics.clone());
app.serve_metrics("/metrics", metrics)?;
```

Metrics are keyed by method, registered route template, and status, with fixed
latency histogram buckets. Raw paths are never labels; unmatched routes,
automatic OPTIONS, and 405s use explicit labels such as `<not-found>`,
`<auto-options>`, and `<method-not-allowed>`. `Metrics::render_prometheus()`
returns Prometheus text exposition format; the registry is in-process.

Enable `otel` (which implies `metrics`) to also record the OpenTelemetry
`http.server.request.count` counter and `http.server.request.duration`
histogram with method, route, and status attributes. Initialize your own
OpenTelemetry global meter provider and exporter. Keldstone does not bundle an
SDK, exporter, or provider lifecycle. `with_tracing(TracingConfig::new())`
additionally emits `keldstone.request` spans and completion events with method,
raw path, matched route template (`route`), status, latency, and request-id
fields; bridge those with a `tracing-opentelemetry` subscriber when
OpenTelemetry traces are needed.

Enable `health` for liveness and readiness routes:

```rust
use keldstone::Health;

app.serve_liveness("/health/live")?;
app.serve_readiness(
    "/health/ready",
    Health::new().check("database", || true),
)?;
```

Liveness returns `{"status":"ok"}` with 200. Readiness returns
`{"status":"ok","checks":{...}}` with 200 when all synchronous and asynchronous
checks pass, otherwise 503 with `"unavailable"`; a panicking or timed-out check
counts as failed. Add async checks with `Health::check_async`; the `Health`
handler awaits them and applies `with_async_timeout` (default five seconds) to
each. The synchronous `is_ready`/`readiness_response` helpers deliberately
report not ready while an async check is configured. Both handlers set
`Cache-Control: no-store`.

## Streaming I/O and real-time

### Streaming request bodies

Request bodies remain buffered by default. Opt in at the server:

```rust
let config = keldstone::ServerConfig::default().with_streaming_request_bodies();
let (server, handle) = app.bind("127.0.0.1:8080", config).await?;
```

Mark a raw route as accepting a streamed body:

```rust
use keldstone::{RawCtx, Text};

async fn upload(ctx: RawCtx<()>) -> Result<Text<String>, keldstone::RequestBodyError> {
    let body = ctx
        .request
        .body_stream
        .clone()
        .ok_or(keldstone::RequestBodyError::Malformed)?;
    let bytes = body.read_to_end().await?;
    Ok(Text(format!("{} bytes", bytes.len())))
}

app.post("/upload").stream_request_body().handle_raw(upload)?;
```

`RawRequest::body_stream` is a cloneable `RequestBody`; `next_chunk()` yields
bounded chunks with backpressure and `read_to_end()` consumes the remainder.
Non-streaming framework routes are buffered automatically in streaming server
mode, so typed JSON handlers keep working. Streaming routes should not be
wrapped by typed middleware that parses the body; body-consuming typed
middleware/inputs remain buffered. Incomplete bodies close the connection
rather than reuse it. The engine body limit/body-read timeout still apply, and
`RequestBodyError` implements `IntoResponse`, mapping TooLarge/TimedOut/Incomplete
or Malformed to 413/408/400 Problem Details; propagating it with `?` gives
streaming handlers the same status behavior as auto-buffered routes. `BodyLimit`
adds a route- or app-scoped byte budget to streamed bodies as chunks are read.

#### Typed NDJSON streaming requests

Enable `streaming-input` and mark a typed route with `.ndjson_body::<T>()`.
The route requires the server's `with_streaming_request_bodies()` opt-in and
`Content-Type: application/x-ndjson`; otherwise it returns 500 or 415 Problem
Details. The handler receives an `NdjsonStream<T>`:

```rust
use keldstone::{Ctx, Json, NdjsonStream, StreamingBodyError};

#[derive(serde::Deserialize, keldstone::JsonSchema)]
struct Event { n: u32 }

async fn ingest(
    ctx: Ctx<(), ()>,
    mut body: NdjsonStream<Event>,
) -> Result<Json<serde_json::Value>, StreamingBodyError> {
    let mut count = 0_u32;
    while body.next().await?.is_some() {
        count += 1;
    }
    Ok(Json(serde_json::json!({ "count": count })))
}

app.post("/ingest")
    .input::<()>()
    .ndjson_body::<Event>()
    .max_line_bytes(64 * 1024)
    .handle(ingest)?;
```

The parser handles chunk boundaries, CRLF, blank lines, and a final line
without a trailing newline. Blank lines are ignored; each line is bounded by
`max_line_bytes` (default 1 MiB). Malformed JSON maps to 400, line/body limits
to 413, and `StreamingBodyError` implements `IntoResponse` for `?` ergonomics.
Path/query/header/cookie fields remain in the typed input contract; body and
file fields on that contract are rejected at registration. Shared guards and
typed layers run through the normal pipeline around the one-shot stream.

### Streaming NDJSON and CSV responses

Enable `streaming-response` (part of `batteries`) and return `NdjsonResponse`
or `CsvResponse` from a handler. Both wrap a `Stream<Item = Result<T, E>>`;
`T` must be serializable and `E` an error type. Declare the matching route
contract: `.response_ndjson::<T>()` for NDJSON (which also requires
`T: JsonSchema`) and `.response_bytes()` for CSV, since CSV uses the existing
opaque byte-stream contract.

```rust
use std::io;

use futures_util::stream;
use keldstone::{Ctx, CsvResponse, NdjsonResponse};
use serde::Serialize;

#[derive(Serialize, keldstone::JsonSchema)]
struct Row {
    id: u32,
    label: String,
}

async fn rows(_ctx: Ctx<(), ()>) -> NdjsonResponse<Row, io::Error> {
    NdjsonResponse::new(stream::iter([
        Ok(Row { id: 1, label: "one".to_owned() }),
        Ok(Row { id: 2, label: "two".to_owned() }),
    ]))
}

async fn csv_rows(_ctx: Ctx<(), ()>) -> CsvResponse<Row, io::Error> {
    CsvResponse::new(
        ["id", "label"],
        stream::iter([Ok(Row { id: 1, label: "one".to_owned() })]),
    )
}

app.get("/rows")
    .input::<()>()
    .response_ndjson::<Row>()
    .handle(rows)?;
app.get("/rows.csv")
    .input::<()>()
    .response_bytes()
    .handle(csv_rows)?;
```

`NdjsonResponse` writes one JSON value per line followed by `\n`.
`CsvResponse` writes one header row and then `csv`'s serde-serialized records;
the header order must match the item's serde field order. Because CSV reuses
the opaque byte-stream contract, OpenAPI and v4 manifest metadata describe
those routes as `application/octet-stream` even though `CsvResponse` sends
`text/csv; charset=utf-8` at runtime; generated clients still consume the body
as byte chunks.

CSV cells are emitted exactly as serialized. Untrusted text beginning with
`=`, `+`, `-`, `@`, a tab, or a carriage return can be interpreted as a
spreadsheet formula. Apply `neutralize_csv_formula` to untrusted text fields
(not numeric fields) before constructing the row, or use a non-spreadsheet
export format when the consumer is not trusted.

| Response | `Content-Type` | Additional headers |
| --- | --- | --- |
| `NdjsonResponse` | `application/x-ndjson` | `Cache-Control: no-store`, `X-Accel-Buffering: no` |
| `CsvResponse` | `text/csv; charset=utf-8` | `Cache-Control: no-store`, `X-Accel-Buffering: no` |

No filename or `Content-Disposition` header is added. Headers are committed
when the response starts, before any item is polled, so an item or encoding
error aborts the response instead of becoming a Problem Details response. This
also applies to a failing first item; validate or open any potentially failing
query before returning the stream. The helpers replace item and encoding
errors with generic I/O errors, so caller error text is not sent to clients.
Integration coverage is in `crates/keldstone/tests/streaming_response.rs`:

```sh
cargo test -p keldstone --features testing,streaming-response --test streaming_response
```

### HTTP trailers

Buffered request trailers are copied into `RawRequest::trailers` on HTTP/1.1
chunked, HTTP/2, and HTTP/3 requests. Streaming request bodies do not expose
trailers because the body is still in flight when the handler starts.

```rust
use http::header::{HeaderName, HeaderValue};
use keldstone::{RawCtx, Response};

async fn checksum(ctx: RawCtx<()>) -> Response {
    let received = ctx
        .request
        .trailers
        .get("x-checksum")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("missing");
    Response::new(http::StatusCode::OK, received.as_bytes().to_vec())
        .with_trailer(
            HeaderName::from_static("x-result"),
            HeaderValue::from_static("ok"),
        )
}
```

Response trailers are emitted after the body on HTTP/1.1 (which selects chunked
framing when trailers are present), HTTP/2, and HTTP/3. Framing, hop-by-hop,
authentication, content metadata, and cookie fields are ignored in trailer
sections; HTTP/1.0 responses ignore trailers.

### Multipart uploads

Enable `multipart` and parse a streaming or buffered request with explicit
limits:

```rust
use keldstone::multipart::{MultipartError, MultipartForm, MultipartLimits};

async fn upload(ctx: keldstone::RawCtx<()>) -> Result<keldstone::Text<String>, MultipartError> {
    let form = MultipartForm::from_request(
        &ctx.request,
        MultipartLimits::default()
            .max_total_bytes(64 * 1024 * 1024)
            .memory_threshold(256 * 1024),
    )
    .await?;
    let file = form.file("file").ok_or(MultipartError::Malformed)?;
    let note = form.text("note").unwrap_or("none");
    let bytes = file.read_all().await.map_err(MultipartError::Io)?;
    Ok(keldstone::Text(format!("note={note}; {} bytes", bytes.len())))
}
```

`MultipartLimits` bounds total, per-part, and non-file field bytes plus part
count. File parts up to `memory_threshold` stay in memory; larger parts spill
to a temporary file removed when the `Upload` drops. `MultipartForm::field`,
`text`, `file`, and `files_named` provide named accessors. `Upload::path`
exposes the temporary path, and `Upload::open` returns an async reader for
pass-through streaming. `MultipartError` converts to a Problem Details
response. The server body limit is an outer hard bound; raise it if
`max_total_bytes` is larger.

### Streaming compression

Buffered compression remains the default. Enable streaming gzip with:

```rust
let app = app.with_compression(
    keldstone::CompressionConfig::new()
        .streaming(true),
);
```

Eligible streaming responses get `Content-Encoding: gzip`, `Vary:
Accept-Encoding`, and no `Content-Length` hint. The gzip trailer is emitted at
normal stream completion. `text/event-stream` is not compressed. Streaming
compression follows the same `206`/`Content-Range` exemption and weakens a
strong `ETag`.

### WebSockets

Enable `websocket` and return an accepted upgrade from a raw route:

```rust
use futures_util::{SinkExt, StreamExt};
use keldstone::{Message, RawCtx, Response, WebSocket, WebSocketError};

async fn echo(ctx: RawCtx<()>) -> Result<Response, WebSocketError> {
    keldstone::websocket::accept(&ctx.request, |mut socket: WebSocket| async move {
        while let Some(Ok(message)) = socket.next().await {
            if let Message::Text(text) = message {
                let _ = socket.send(Message::Text(format!("echo:{text}").into())).await;
            }
        }
    })
}

app.get("/ws").handle_raw(echo)?;
```

#### Typed WebSocket routes

Enable `websocket` to declare typed handshake input and JSON message types:

```rust
use keldstone::WebSocketSession;
use serde::{Deserialize, Serialize};

#[derive(keldstone::Input)]
struct Room { #[input(path)] room: String }
#[derive(Deserialize, keldstone::JsonSchema)]
struct ClientMessage { text: String }
#[derive(Serialize, keldstone::JsonSchema)]
struct ServerMessage { room: String, text: String }

async fn chat(mut session: WebSocketSession<Room, (), ClientMessage, ServerMessage>) {
    while let Ok(Some(message)) = session.recv().await {
        let room = session.input.room.clone();
        if session.send(ServerMessage { room, text: message.text }).await.is_err() {
            break;
        }
    }
}

app.websocket("/chat/{room}")
    .name("chat")
    .tag("chat")
    .operation_id("chat")
    .input::<Room>()
    .messages::<ClientMessage, ServerMessage>()
    .guard(require_user)
    .handle(chat)?;
```

Handshake input is decoded before upgrade; guards run before upgrade and may
return ordinary Problem Details. App/group middleware wraps the handshake.
JSON text is the default message codec; binary messages on JSON routes are
rejected with close code 1003. Enable `websocket-binary` to select a codec
such as `MessagePackCodec` via `.codec(...)`, which adds bounded binary
MessagePack/custom codec sessions and codec metadata in manifests, OpenAPI,
and AsyncAPI. `recv` handles ping/pong internally, and the session exposes
`send`, `close`, typed input/state via `Deref`, and raw snapshots when
`.with_raw_request()` is used. `websocket-http2` registers the implicit HTTP/2
CONNECT route. Manifest v5 includes WebSocket contracts and generated
TypeScript v5 clients expose typed WebSocket connection methods
(`WebSocketConnection<ServerMessage, ClientMessage>`); managed and codec routes
support the opt-in `websocket-deflate` option.

`accept` validates the HTTP/1.1 `Connection`/`Upgrade`, version, key, and empty
body, writes `101 Switching Protocols`, and hands the connection to the
handler after the response head. `accept_with_config` supplies a
`WebSocketConfig` for frame/message limits.

For subprotocol selection, heartbeats, or idle timeouts, use the managed
session API:

```rust
use keldstone::websocket::{WebSocketOptions, accept_with_options};
use keldstone::{ManagedWebSocket, Message, Response, WebSocketError};

async fn managed(ctx: keldstone::RawCtx<()>) -> Result<Response, WebSocketError> {
    accept_with_options(
        &ctx.request,
        WebSocketOptions::new()
            .protocols(["chat", "superchat"])
            .idle_timeout(std::time::Duration::from_secs(60))
            .heartbeat_interval(std::time::Duration::from_secs(20)),
        |mut socket: ManagedWebSocket| async move {
            while let Ok(Some(Message::Text(text))) = socket.recv().await {
                let _ = socket.send(Message::Text(format!("echo:{text}").into())).await;
            }
        },
    )
}
```

Subprotocols are selected in server preference order from the client's
offered list. `ManagedWebSocket::recv` sends pings while waiting and returns
`WebSocketSessionError::IdleTimeout` when configured; use `send` and `close`
for output. HTTP/1.1 and TLS listeners use the same upgrade path. HTTP/2
extended CONNECT is available through the `websocket-http2` feature; HTTP/3
WebTransport/extended CONNECT remain unsupported.

The opt-in `websocket-deflate` feature enables RFC 7692 `permessage-deflate`
through managed route options (default off) and through
`accept_deflate_with_options` / `DeflateWebSocket`, using Soketto framing with
`ws-pmd` negotiation/codecs for the raw API.

Enable `websocket-http2` to accept RFC 8441 extended CONNECT WebSockets over
HTTP/2. Register the WebSocket handler for CONNECT (and GET as well if the same
endpoint must serve HTTP/1.1):

```rust
use keldstone::{Method, RawCtx, Response, WebSocketError};

async fn websocket(ctx: RawCtx<()>) -> Result<Response, WebSocketError> {
    keldstone::websocket::accept(&ctx.request, |mut socket| async move {
        while let Some(Ok(message)) = futures_util::StreamExt::next(&mut socket).await {
            if let keldstone::Message::Text(text) = message {
                let _ = futures_util::SinkExt::send(
                    &mut socket,
                    keldstone::Message::text(text),
                ).await;
            }
        }
    })
}

let mut app = keldstone::App::new(());
app.connect("/ws").handle_raw(websocket)?;
app.get("/ws").handle_raw(websocket)?;
```

HTTP/2 WebSockets use a 200 response (not 101), omit Upgrade/Connection
headers, and do not require `Sec-WebSocket-Key`; subprotocol and
`permessage-deflate` negotiation are shared with HTTP/1.1. Plain CONNECT
without an extended protocol remains rejected, and HTTP/3 WebSockets remain
unsupported.

### Cooperative cancellation

Enable cooperative cancellation with `.with_cancellation()`; every request then
receives a `CancellationToken` in extensions. It is cancelled when the handler
timeout expires, when a handler panics, or when a streaming response body is
dropped (including after the stream completes).

```rust
use keldstone::{CancellationToken, Ctx, NoContent};

async fn work(ctx: Ctx<(), ()>) -> NoContent {
    let token = ctx.extensions().get::<CancellationToken>().unwrap().clone();
    tokio::spawn(async move {
        token.cancelled().await;
        // stop background work
    });
    NoContent
}
```

Handlers and upgrade callbacks can capture the token and select on
`token.cancelled()`. This is cooperative; a peer FIN while a handler is
running is not automatically an abort signal (ADR 0006), and server shutdown
continues to use graceful drain/abort behavior.

Transport-level cancellation is separate from this cooperative token. HTTP/2
peer `RST_STREAM` drops an already-running pipeline future and stops response
delivery; HTTP/3 propagates remote stream termination while a streaming request
body is being pumped. Local body-limit and body-timeout failures still reach
the handler. Peer cancellation does not fire the cooperative
`CancellationToken`; timeout, panic, and streaming-response drop do. HTTP/3
cancellation after a fully completed request body is not observed.

## Raw routes

```rust
use keldstone::{RawCtx, Response};

async fn raw(ctx: RawCtx<()>) -> Response {
    Response::new(http::StatusCode::OK, "plain text")
}

let mut app = keldstone::App::new(());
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
`App::with_handler_timeout(Duration)`. The budget covers app/group middleware,
route matching, input decoding, typed layers, guards, and the handler;
exceeding it drops the pipeline future and returns a 504 Problem Details
response.

Panics from the same pipeline are caught and converted into a 500 Problem
Details response. A panic does not terminate the server or the application.
The timeout and panic boundary do not add heap allocations to the typed fast
path.

Streaming response bodies are produced after the handler returns its
`Response`; the handler budget does not limit response streaming. Peer-FIN
cancellation while a handler is running is not detected automatically;
handler timeout/panic cancels the cooperative `CancellationToken`, and
dropping a streaming response cancels it as well (see ADR 0006).

### TLS transport

Native HTTP/1.1 over TLS is available behind the optional `tls` feature
(`keldstone = { features = ["tls"] }`):

```rust
use std::time::Duration;
use keldstone::{ServerConfig, TlsConfig, TransportConfig};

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
also configured. `TlsConfig::from_pem` accepts PEM bytes, and
`from_pem_with_client_ca` (or `from_pem_files_with_client_ca`) requires client
certificates signed by a supplied CA bundle. `TlsConfig::from_reloader_with_client_ca`
combines mTLS with certificate rotation. `from_rustls` remains the escape hatch
for an already-built `rustls::ServerConfig` with other policy. Low-level engine
callers can use `keldstone_http::serve_transport` with the same `TransportConfig`.

For SNI, wildcard certificates, and certificate rotation, build a
`CertificateReloader` and attach it with `TlsConfig::from_reloader`:

```rust
use keldstone::{CertificateReloader, TlsConfig};

let reloader = CertificateReloader::new()
    .with_default_pem_files("cert.pem", "key.pem")?
    .with_sni_pem_files("api.example.com", "api-cert.pem", "api-key.pem")?
    .with_sni_pem_files("*.example.org", "wild-cert.pem", "wild-key.pem")?;
let transport = keldstone::TransportConfig::new()
    .tls(TlsConfig::from_reloader(reloader.clone())?);

// Later, for example from a file watcher:
reloader.reload_default_pem_files("cert.pem", "key.pem")?;
reloader.reload_sni_pem_files("api.example.com", "api-cert.pem", "api-key.pem")?;
```

SNI resolution prefers an exact name, then the longest single-label wildcard,
then the default certificate. Certificates are parsed before a write lock swap,
so concurrent handshakes see a complete old or new key pair; a failed reload
leaves the previous certificate active. New TCP/TLS, HTTP/2, and HTTP/3
connections pick up the current set, while established connections keep the
certificate selected at handshake time. `remove_sni` removes a mapping. TLS
1.0/1.1, automatic OCSP fetching/refresh, 0-RTT, and a certificate file watcher
remain outside the convenience API; use `CertificateReloader::set_default_ocsp`
or `reload_default_pem_with_ocsp` with a DER response obtained by your
deployment tooling, and schedule `reload_*_pem_files` as needed. Other TLS
policy uses `TlsConfig::from_rustls`. The separate
experimental [`keldstone-acme`](integrations.md#acme-certificates) crate can
provision HTTP-01 certificates into a `CertificateReloader`.

### HTTP/2 transport

HTTP/2 is available behind the optional `http2` feature
(`keldstone = { features = ["tls", "http2"] }`, or `["http2"]` for h2c only).
It can run over TLS with ALPN, or as a prior-knowledge h2c listener without
TLS:

```rust
use keldstone::{Http2Config, TlsConfig, TransportConfig};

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
`Scheme::Http` for h2c. The server advertises RFC 8441 extended CONNECT for
WebSockets when the `websocket-http2` feature is enabled; plain CONNECT remains
rejected.

### HTTP/3 transport

HTTP/3 over QUIC is available behind the optional `http3` feature (which
implies `tls` and `http2` for shared HTTP semantics):

```rust
use keldstone::{Http3Config, TlsConfig, TransportConfig};

let h3 = Http3Config::new()
    .max_concurrent_streams(100)?
    .max_in_flight_requests(256)?;
let transport = TransportConfig::new()
    .tls(TlsConfig::from_pem_files("cert.pem", "key.pem")?)
    .http3(h3)?;
let (server, handle) = app
    .bind_transport("0.0.0.0:443", ServerConfig::default(), transport)
    .await?;
```

`TransportConfig::http3` requires a TLS configuration; it returns an error
otherwise. The listener binds UDP on the same address and port as TCP, uses
ALPN `h3`, and requires TLS 1.3 (the convenience `TlsConfig::from_pem`
configuration supports it). TCP remains available for HTTP/1.1/HTTP/2
fallback on the same port.

HTTP/3 requests use `Version::Http3` and `Scheme::Https` and flow through the
same typed/raw routes, middleware, contracts, and OpenAPI metadata. Header
and body limits and timeouts come from `ServerConfig`; `Http3Config` defaults
to 100 concurrent bidirectional streams per connection and 256 in-flight
requests per listener. With `ServerConfig::stream_request_bodies`, request
bodies use the existing `RequestBody` stream; otherwise they are buffered.
Response bodies may stream. Server shutdown sends an HTTP/3 GOAWAY and drains
within `Timeouts.shutdown_grace`.

QUIC early data is disabled by default; `Http3Config::allow_early_data(true)`
enables it and dispatches only `GET`/`HEAD`/`OPTIONS` early requests, while
other early requests receive 425 Too Early. Buffered request trailers are
available through `RawRequest::trailers`, and response trailers are emitted
after the body; streaming request trailers are not exposed.

HTTP/3 validates the request fields the `h3` crate leaves to the application:
`Content-Length` must be a single decimal value that matches the body, a
declared length above `Limits.max_body_bytes` receives 413, connection-specific
fields are rejected, and `TE` may only name `trailers`. Extended CONNECT is not
implemented, so `CONNECT` receives 501 and a `:protocol` field on another
request is rejected. These checks cover the same framing concerns as the
HTTP/2 engine.

This HTTP/3 surface does not implement WebTransport, extended CONNECT, or
server push. Requests with an `Expect` header receive 417 because informational
responses are not sent. `Alt-Svc` is supplied by the passive `AltSvc`
middleware rather than host/UDP discovery; expose both TCP and UDP 443 and
configure the public routing contract.

Runnable framework examples are
[tls_http2.rs](../crates/keldstone/examples/tls_http2.rs) and
[h2c.rs](../crates/keldstone/examples/h2c.rs); the HTTP/3 example is
[http3.rs](../crates/keldstone/examples/http3.rs).

## Allocation evidence

`crates/keldstone/tests/allocation.rs` runs the typed framework on a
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

## Batteries, CLI, and integrations

`batteries` is an opt-in meta-feature for applications that want the complete
web surface:

```toml
[dependencies]
keldstone = { version = "1.5.2", features = ["batteries"] }
```

It enables the Wave 2–4 web features plus TLS, HTTP/2, HTTP/3, validation, and
testing helpers. The default `keldstone` dependency graph remains lean;
production applications can enable individual features instead.

The `keldstone` CLI creates and drives projects:

```sh
keldstone new my-api
keldstone dev
keldstone routes
keldstone openapi
keldstone client client.ts
```

Starters include an exporter at `src/bin/export.rs` supporting `--manifest`,
`--manifest-v3`, `--manifest-v4`, `--manifest-v5`, and `--openapi`; the CLI
uses that convention when no explicit file is passed. Use
`keldstone client --manifest-v3` for multipart file fields and
`keldstone client --manifest-v5` for WebSocket and typed streaming-request
contracts.
See the [CLI guide](cli.md) and the [cookbook](cookbook.md).

Official integration crates:

- `keldstone-sqlx` provides a generic `Database<DB>` pool wrapper and safe
  `DbError` Problem Details mapping. See the
  [SQLx recipe](integrations.md#sqlx).
- `keldstone-templates` provides optional Askama and MiniJinja response helpers.
  See the [template recipes](integrations.md#templates).

Deployment guidance is in the [deployment guide](deployment.md). The roadmap
is complete; the individual ADRs remain the source of truth for feature
decisions.

## Current limitations

The consolidated list is in [Limitations and non-goals](limitations.md).

- Group middleware applies only to routes registered after the layer call and
  not to automatic OPTIONS, 404, or 405 responses; app-level middleware covers
  those cases. Route-scoped middleware runs after group middleware and before
  input extraction.
- Input constraints cover numeric `min`/`max`, `String`/`Vec` length, and the
  `in` allow-list by default. `pattern`, `format`, and nested body validation
  require the optional `validation` feature.
- Scalar constraints and header/cookie fields are available in manifest v2
  and in generated v2 clients; manifest v1 omits them, and the Rust server
  remains authoritative.
- `TestClient` and `TestServer` require the optional `testing` feature.
- Static files support single and multipart byte ranges and `If-Range`; at most
  16 ranges are honored, and directory listings are opt-in.
- Sessions support absolute or sliding TTLs and previous-key rotation; the
  bundled store is in-process and bounded by entry count. `keldstone-redis`
  provides opt-in shared session, rate-limit, idempotency, response-cache, and
  login-lockout stores over one `ConnectionManager` (not Cluster/Sentinel
  discovery). CSRF uses a session token via the configured request header or an
  optional buffered URL-encoded form field.
- Trusted-proxy support accepts exact peer IPs, CIDRs, RFC 7239 `Forwarded`,
  and legacy `X-Forwarded-For`/`X-Forwarded-Proto` fallback. Rate limits support
  fixed-window, sliding-window-counter, and token-bucket policies in memory
  and Redis; custom store I/O errors fail open, while unsupported algorithms
  fail with a safe server error.
- SSE includes an `SseEventLog`/`Last-Event-ID` replay helper; live event
  generation remains application-owned.
- OpenAPI export includes schema-bearing typed routes only; raw routes,
  raw/text responses, and HEAD/OPTIONS are excluded. Security schemes are
  inferred for canonical auth extractors, or declared explicitly with
  `OpenApiInfo::security_scheme` and `TypedRouteBuilder::security`. The default
  docs viewer is self-contained; Scalar, ReDoc, and Swagger UI presets load
  configurable external assets and require matching CSP allowances.
- Manifest v1–v5 remain supported, and manifest v6 adds declared error and
  deprecation metadata; `keldstone-client` consumes v1–v6, while
  `keldstone-client-gen` consumes v6 or OpenAPI 3.1. Starters export v2 by
  default and v3/v4/v5/v6 through their explicit flags.
  XML/YAML/MessagePack clients and non-JSON buffered response wrappers
  remain a documented boundary.
- The optional developer panel is embedded and snapshots routes when mounted;
  see the [panel guide](panel.md) for access, CSP, browser header/cookie
  limits, and deferred operational views.
  Metrics are in-process route-template Prometheus metrics. Health checks are
  synchronous or async with a per-check timeout; the synchronous helpers report
  not ready while an async check is configured. The `otel` feature requires an
  application-configured meter provider. Tracing spans can be bridged with
  `tracing-opentelemetry`; no OpenTelemetry SDK/exporter is bundled.
- `batteries` is opt-in and pulls the full web dependency surface. The CLI
  `dev` command runs `cargo run` rather than watching files; export commands
  use an explicit file or the starter `src/bin/export.rs` convention. Client
  generation requires Node.js and accepts manifest v1-v6.
- `keldstone-sqlx` is a pool/migration helper (drivers and transaction policy
  remain application-owned; the `migrate` feature adds status/verify/rollback
  reporting and generated starters include DB admin binaries). `keldstone-seaorm`
  is an optional adapter; `keldstone-stack` lifecycle hooks and the jobs outbox
  helper are documented in the integration guide.
  `keldstone-templates` wraps Askama/MiniJinja rendering; loading/reloading and
  asset pipelines remain application concerns.
- No borrowed zero-copy raw route handler; raw request snapshots are owned.
- Request bodies are buffered by default. Streaming bodies require the server
  opt-in and either an explicit streaming raw route or the `streaming-input`
  NDJSON typed route. Other typed bodies remain buffered.
  Buffered request trailers are exposed through `RawRequest::trailers`; streaming
  request trailers are not exposed. WebSockets are available over HTTP/1.1/TLS
  and, with `websocket-http2`, HTTP/2 extended CONNECT; HTTP/3 WebSockets are
  not supported. Subprotocol selection and managed idle/heartbeat sessions are
  available; typed JSON WebSocket routes use managed sessions and manifest v5.
  Opt-in `websocket-deflate` adds `permessage-deflate` to managed/typed routes
  and the raw Soketto API. Multipart storage is bounded memory/temp-
  file spooling with named accessors and async readers.
- Streaming compression is opt-in and supports gzip, deflate, Brotli
  (`compression-brotli`), and Zstandard (`compression-zstd`) where enabled; SSE
  is skipped. Request decompression is bounded and opt-in. The default buffered
  compression policy remains gzip-only.
- Native TLS, HTTP/2, and HTTP/3 are feature-gated behind `tls`, `http2`, and
  `http3`; HTTP/1.1 remains the default. Clear-text HTTP/2 is prior-knowledge
  only, HTTP/1.1 Upgrade to h2c is not supported, and HTTP/3 requires TLS 1.3,
  UDP exposure on the listener's port, and does not support WebTransport,
  extended CONNECT, or server push. Trailer visibility covers buffered
  request/response paths; 0-RTT is opt-in for safe methods, and `AltSvc` is
  available as passive response middleware.
- Generated clients cover schema-bearing non-HEAD/OPTIONS routes only; see the
  [client guide](client.md) for the supported schema subset.
