# ADR 0014: Wave 1 routing, middleware, and input contracts

- Status: Accepted
- Date: 2026-12-26
- Scope: Post-M6 Wave 1 of the Rust framework roadmap
- Related: [ADR 0004](0004-performance-fallbacks.md),
  [ADR 0011](0011-tls-http2-foundations.md),
  [ADR 0012](0012-m6-transport-api-and-limits.md)

## Context

The framework currently has flat routes, typed route layers that run after input
extraction, and application built-ins with fixed configuration methods. It does
not have route groups, user-defined route-agnostic middleware, typed header or
cookie inputs, wire-name overrides, richer scalar constraints, or a test client.

Those gaps force applications to duplicate plumbing around every route and make
larger applications harder to organize. The missing pieces must be added
without changing the existing typed HTTP/1.1 allocation budget or making the
default dependency graph carry the later batteries.

## Decisions

### Two middleware tiers

Keep the existing typed `Layer<C, S>` after input extraction. Add a route-agnostic
`Middleware<S>` for the application boundary and route groups.

`Middleware<S>` receives a `RequestContext` with the copied semantic request,
shared state, typed extensions, and optional `RouteInfo` (route template and
optional name). It calls `NextHttp::run` with the context and receives the
response. It can insert typed extensions before calling the handler or
short-circuit with a response.

Applications register global middleware with `App::layer`. The registration
order is outer-to-inner. Existing built-ins keep their order: request ids are
resolved before user middleware, user middleware wraps CORS preflight and route
dispatch, and CORS response headers, compression, request-id response headers,
and tracing run after the middleware chain.

The handler timeout and panic boundary now wrap the user middleware chain and
routing, rather than only the endpoint call. Response streaming and final
response writing remain outside that boundary.

Group middleware is registered with `Group::layer`. It applies to matched group
endpoints before input extraction. Because it is attached to the endpoint, it
also applies to an implicit HEAD for a GET route, but not to automatic OPTIONS,
404, or 405 responses. App-level middleware applies to all of those.

`App::layer` and `Group::layer` layers apply in registration order. Group layers
apply to routes registered after the layer call; configure layers before routes
or nested groups. This avoids a runtime group-layer lookup on every request.

### Route groups

`App::group(prefix, configure)` borrows the app for the configure closure and
flattens the prefix into each registered route's pattern at registration time.
Groups nest by prefix composition. Group prefixes must start with `/`, must not
end with `/` unless exactly `/`, and cannot contain a catch-all parameter.
Route paths still must start with `/`; a relative path inside a group fails
registration instead of being appended to the prefix.

`RouteBuilder::name` and `TypedRouteBuilder::name` set an optional route name.
Route metadata is exposed through `App::route_metadata()` and is also available
to group middleware through `RequestContext::route()`.

### Typed header and cookie inputs

Extend `#[derive(Input)]` with:

- `#[input(header)]` / `#[input(header = "wire-name")]`;
- `#[input(cookie)]` / `#[input(cookie = "wire-name")]`;
- `rename = "wire-name"` for path, query, body, header, and cookie fields.

Header and cookie fields reuse the scalar/`Option`/`Vec` conversion and
constraint model used by path and query fields. Errors point at
`#/headers/<name>` or `#/cookies/<name>`. Header names are matched
case-insensitively; cookie names are case-sensitive. Repeated header fields use
the same single/optional/repeated rules as query fields.

The core `RawInput` gains an optional borrowed `RequestFields` source and a
`with_fields` builder. The facade implements it over the engine's borrowed
header view and the `cookie` parser. This avoids constructing a header map or
copying unrelated headers. Existing `RawInput::new(path, query, body)` remains
compatible for manual inputs.

### Validation

- `in = ["a", "b"]` (an allow-list) is part of the core input contract and has
  no extra dependency.
- Enable the optional `validation` feature for:
  - `pattern = "..."` on string fields;
  - `format = "email" | "uuid" | "ip" | "ipv4" | "ipv6"`;
  - `#[input(body, validate)]` using `garde` validation of the nested body type.

Validation failures use stable codes `enum`, `pattern`, and `format` for the
new scalar constraints. `garde` reports are mapped to JSON pointers below
`#/body` with code `invalid`. `garde` is re-exported by the facade under the
feature so applications can derive it without a second dependency.

The validation feature is not enabled by default. The later `batteries`
feature is expected to include it.

### Response and error ergonomics

Add `Text`, `Html`, `Bytes`, and `Redirect` response wrappers. `Redirect::to`
uses `303 See Other`; explicit status constructors are available for other 3xx
redirects.

Add `App::with_error_hook`. The hook receives an owned `ErrorContext` (method,
path, status, optional request id) after response shaping for every response
whose status is 4xx or 5xx. This covers validation failures, handler errors,
panics, and timeouts without changing the response body or requiring a new
response extension. A panic in the hook is caught and ignored.

### Testing

Add an optional `testing` feature. It exposes:

- `TestClient`/`TestResponse`, which invoke the full app pipeline in-process
  with a synthesized semantic request and collect buffered or streaming
  response bodies;
- `TestServer`, which binds `127.0.0.1:0`, spawns the real server, and exposes
  its address and graceful shutdown.

The testing feature is not enabled by default. It forwards to a `testing`
feature in `keldstone-http` that provides the safe request builder; no unsafe
test code is needed in the facade.

### Performance and compatibility

- No app middleware: the request path remains allocation-free apart from the
  existing erased endpoint future.
- Group layers: no context or extra future boxing when a group has no layers.
- Group prefixes are compiled into route patterns at registration; no
  per-request prefix allocation or group hierarchy walk.
- Header and cookie extraction scans borrowed values and does not materialize a
  header map. Owned scalar targets allocate as their type requires.
- Validation code is generated only for constrained fields; the route fast path
  is unchanged when no constraints are present.
- The testing feature has no runtime presence when disabled.
- Node and TypeScript packages are unchanged by this wave.

## Consequences

- Existing routes, typed layers, guards, built-ins, and the one-allocation
  static-GET gate remain unchanged.
- Route groups require callers to configure group layers before registering
  routes; the rule is documented and covered by tests.
- OpenAPI and client-manifest expansion can consume the new route metadata and
  `Input::header_contract()`/`Input::cookie_contract()` later without changing
  the runtime decode path.
- Later waves still own static files, sessions/auth, SSE/WebSockets, request
  streaming, OpenAPI, metrics, CLI, and integrations.
