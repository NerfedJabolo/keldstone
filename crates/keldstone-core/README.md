# keldstone-core

Framework-independent building blocks for Keldstone: immutable route matching,
typed input contracts, and RFC 9457 problem details. The crate has no HTTP
parser, listener, or wire implementation; `keldstone-http` owns the engine and
the `keldstone` facade re-exports these types for application code.

Most applications should depend on `keldstone`. Depend on `keldstone-core`
directly for adapters, code generators, desktop/embedded integrations, or
tests that need Keldstone's routing and contract semantics without a server.

## Cargo features

None. Optional input validation, multipart parsing, and server behavior live
in the facade and companion crates, not here.

## Quick start

```rust
use http::{Method, StatusCode};
use keldstone_core::{ProblemDetails, RouteMatch, RoutePattern, Router};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pattern = RoutePattern::parse("/users/{id}")?;
    let mut router = Router::new();
    router.insert(Method::GET, &pattern, "get_user")?;

    match router.match_route(&Method::GET, "/users/42") {
        RouteMatch::Found { endpoint, captures } => {
            assert_eq!(*endpoint, "get_user");
            assert_eq!(captures.first().copied(), Some("42"));
        }
        other => panic!("unexpected match: {other:?}"),
    }

    let problem = ProblemDetails::not_found("no user has that id");
    assert_eq!(problem.status(), StatusCode::NOT_FOUND);
    Ok(())
}
```

The example uses the `http` crate directly; it is Keldstone's shared HTTP type
dependency and the type source for `Method`, `StatusCode`, and headers.

## Public API

- **Routing:** `Router<T>`, `RoutePattern`, `RouteMatch`, `RouteConflict`,
  `PatternError`, `RouteRenderError`, `CaptureValues`, and
  `expand_allowed_methods`. Patterns support static segments, `{param}`, and
  a final `{*catch_all}`.
- **Inputs:** the `Input`, `FromInput`, `Scalar`, and `RequestFields` traits;
  `PathParams`, `QueryParams`, `RawInput`, `InputError`, and the
  `decode_path_params`, `parse_query`, and `decode_json_body` helpers.
- **Contract metadata:** `InputContract`, `InputField`, `InputBody`,
  `InputFile`, `InputConstraint`, `InputBound`, `InputPart`, `InputSecurity`,
  `ResponseContract`, and `JsonSchemaDocument`. The facade lowers these inert
  values into route catalogs, OpenAPI, and client manifests.
- **Errors:** `ProblemDetails`, `ValidationErrors`, and `ValidationIssue`
  (RFC 9457 fields plus structured `pointer`/`code`/`message` issues).
  `ProblemDetails` provides canonical shorthand constructors such as
  `bad_request`, `unauthorized`, `forbidden`, `not_found`, `conflict`,
  `unprocessable_entity`, `too_many_requests`, `internal`, and
  `service_unavailable` for safe client-facing detail text.
- **Shared invariants:** `truncate_utf8` / `truncate_utf8_str` for UTF-8-safe
  bounded diagnostics, and `KeyBuilder` / `hex_lower` for length-framed
  composite store keys. Use these rather than local delimiter joining or byte
  truncation.

## Semantics and limits

- Patterns are ASCII and must start with `/`; whitespace, `?`, `#`, and
  duplicate parameter names are rejected. A catch-all must be the last
  segment. Matching prefers static over parameter over catch-all branches.
- Matching returns raw captured slices. Percent decoding, field mapping, and
  validation belong to the endpoint/facade, not the router.
- `HEAD` falls back to a registered `GET`; automatic `OPTIONS`, `405`, and
  `Allow` handling are represented by `RouteMatch` and
  `expand_allowed_methods`. The router does not create responses.
- The router is immutable for matching and is intended to be fully registered
  before serving. A duplicate method at the same structural path is a
  `RouteConflict`.
- Scalar constraints (`min`/`max`, lengths, `in`) are represented here.
  `pattern`/`format` validation, nested body validation, file extraction, and
  request-body limits require the facade and its feature-gated modules.
- Contract metadata is descriptive. `keldstone-core` does not emit OpenAPI,
  manifests, or TypeScript clients; the facade and CLI do.

## Documentation

- [Rust framework guide](../../docs/framework.md) — input contracts, handlers,
  and the RFC 9457 error model.
- [Batteries and feature reference](../../docs/batteries.md) — core feature
  flags and companion crates.
- [Limitations and non-goals](../../docs/limitations.md).
- [Workspace overview](../../README.md).
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone`](../keldstone) — public application facade and re-exports.
- [`keldstone-derive`](../keldstone-derive) — `Input` and `ApiError` derives.
- [`keldstone-http`](../keldstone-http) — HTTP/1.1, TLS, HTTP/2, and HTTP/3 engine.
