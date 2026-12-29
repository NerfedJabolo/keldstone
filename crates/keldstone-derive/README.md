# keldstone-derive

Procedural derives for Keldstone route contracts: `Input` for typed request
decoding/metadata and `ApiError` for static Problem Details error contracts.

The facade re-exports both macros, so application code uses
`#[derive(keldstone::Input)]` and `#[derive(keldstone::ApiError)]`. The generated
code refers to the facade as `::keldstone`; this crate is not a standalone API
without a `keldstone` package at that path.

## Cargo features

None. The behavior of constraint attributes depends on facade features:
`pattern`, `format`, and body `validate` require `keldstone`'s `validation`
feature, and `#[input(file)]` requires its multipart support.

## Input example

```rust
use keldstone::Input;

#[derive(Input)]
struct GetUser {
    #[input(path, min = 1)]
    id: u32,
    #[input(query, min_len = 1, max_len = 64)]
    search: Option<String>,
    #[input(header = "x-request-id")]
    request_id: Option<String>,
}
```

Each field has exactly one `#[input(...)]` attribute:

- `path`, `query`, `header`, or `cookie` decode that request part. Header names
  match case-insensitively; cookie names are case-sensitive. Use
  `header = "x-name"` or `cookie = "name"` for the immediate wire-name form.
- `body` deserializes the single JSON body field. At most one field may be a
  body field.
- `file` collects a top-level multipart file into `Upload`, `Option<Upload>`,
  `Vec<Upload>`, or `Option<Vec<Upload>>`; it requires facade multipart
  support.
- `rename = "wire-name"` overrides the wire name for path, query, body, and
  the `header`/`cookie` forms.
- Path, query, header, and cookie fields accept `min`, `max`, `min_len`,
  `max_len`, `pattern`, `format`, and `in = [...]` constraints where the field
  type supports them. `pattern` and `format` need the facade `validation`
  feature; body `validate` performs nested validation and needs the same.

Supported inputs are named-field structs. Generics, enums, tuple structs,
unit structs, nested file fields inside a body struct, and fields without
exactly one input attribute are compile-time errors.

## Error contract example

```rust
#[derive(Debug, keldstone::ApiError)]
enum UserError {
    #[api_error(
        status = 404,
        title = "User not found",
        type_uri = "https://example.test/problems/user-not-found",
        description = "The requested user does not exist.",
        detail = "No user has that id."
    )]
    NotFound,
    #[api_error(status = 409, title = "Email already taken")]
    EmailTaken,
}
```

`ApiError` derives `ApiError` and `IntoResponse` for unit structs and enums
whose variants are all unit variants. `status` and `title` are required;
`type_uri` defaults to `about:blank`, and `description`/`detail` are optional.
At least one variant is required for an enum. Implement `ApiError` and
`IntoResponse` manually for data-carrying errors or dynamic details, and
attach metadata to a route with `.errors::<E>()`.

## Boundaries

- The derive embeds schema and constraint metadata consumed by the facade,
  OpenAPI export, and client manifests. It does not itself validate at
  runtime; the facade does.
- Input failures are reported with RFC 9457 `ProblemDetails` and structured
  validation issues pointing at the failing field.
- `ApiError` metadata is static. The generated response body contains only the
  declared type, status, title, and optional detail, never arbitrary error
  data.
- These macros generate `::keldstone` paths. Do not rename or vendor the facade
  dependency without replacing the derive; there is no crate-path override.
- The crate is re-exported by the facade. Direct use is intended for
  re-implementing wrappers in the same ecosystem, not for bypassing the
  facade.

## Documentation

- [Input contracts](../../docs/framework.md#input-contracts) and
  [typed error contracts](../../docs/framework.md#typed-error-contracts-and-development-diagnostics)
  in the framework guide.
- [Batteries and feature reference](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone`](../keldstone) — public facade and macro re-exports.
- [`keldstone-core`](../keldstone-core) — `Input`, `ApiError`, contract, and
  problem-details traits and types implemented by the derives.
