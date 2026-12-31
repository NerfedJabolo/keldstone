# keldstone-client-gen

Rust-native client generation for Keldstone contract manifests and OpenAPI 3.1.
The default target is a small typed Rust module wrapping
[`keldstone-http-client`](../keldstone-http-client), with request/response types,
declared error mappings, base URL configuration, and generic bearer/API-key
header helpers. The additive Python target (`--language python`) emits one
self-contained Python 3 module that uses only the standard library: dataclasses,
enums, typed operation methods, declared error classes, and a synchronous
`urllib` client with base URL and authentication-header support.

There is no runtime dependency on Keldstone core for either target. A consuming
Rust crate needs only:

```toml
[dependencies]
keldstone-http-client = "1"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
```

The generated Rust module does not name any `reqwest` types. It parses the HTTP
method literal into the method type required by `keldstone-http-client`.

A Python consumer needs no packages and no `pip` install. The generated Python
module targets Python 3.9 or newer and is validated by the test suite with the
`python3` available on the machine.

Write the generated Rust source to a module, for example
`src/api_client.rs`, and include it with `mod api_client;`. Write the generated
Python source to a file such as `api_client.py` and import it directly.

## Supported subset

Both the Rust and Python targets use the same parsed contract model and target
buffered JSON HTTP operations. They support:

- Keldstone contract manifest v6 JSON, as produced by
  `App::contract_manifest_v6_json()`;
- OpenAPI 3.1 JSON documents using local `#/components/...` references;
- `GET`, `POST`, `PUT`, `PATCH`, and `DELETE`;
- required/optional path, query, and header parameters, including nullable
  query/header schemas (rendered as `Option<T>`; `None` omits the parameter);
- JSON request bodies and JSON success responses;
- schema kinds `string`, `integer`, `number`, `boolean`, `null`, string
  `enum`, `array`, `object`, `map`, `nullable`, and untagged `union`;
- exact declared success statuses and declared non-2xx error statuses;
- route summaries, descriptions, tags, deprecation, and sunset metadata in
  generated documentation (rustdoc or Python docstrings);
- base URL configuration and generic bearer/API-key header helpers.

Nullable query and header parameters are accepted whether or not they are
marked `required`. The generated input field is `Option<T>`, and `None` omits
the parameter from the request; `required: true` does not force a client-side
value because a JSON `null` has no wire representation. Nullable path
parameters are rejected: a path parameter always needs a non-null value.
Nullable query/header schemas are unwrapped before generation, so the input
field is never `Option<Option<T>>` (or the Python equivalent).

The following are explicitly deferred for both targets. Unsupported inputs that
can be represented in a manifest or OpenAPI document are rejected with a clear
error by default. Pass `GenerationOptions { skip_unsupported: true }` (or
`--skip-unsupported` on the command line) to omit operations or routes that use
them instead, while continuing to generate every supported buffered JSON
operation in the same document. Malformed document-level input still fails;
skip mode is operation/route-level, so unsupported path-level constructs such
as an external `$ref` on a path item or path-level parameter errors still fail
the document. The skipped count is reported through
`GeneratedClient::skipped_operation_count()`. Raw routes and operations excluded
by the input formats are omitted as noted:

- multipart file uploads and `file` schemas;
- `urlencoded`, `multipart`, XML, YAML, and MessagePack request bodies;
- SSE, NDJSON, raw-byte responses, and streaming request bodies;
- WebSocket operations and WebSocket message contracts;
- cookie input parameters;
- raw routes that have no declared HTTP client contract (excluded by manifest
  export and not represented in this crate's input model);
- server generation.

Manifest input must be version 6. OpenAPI input must be 3.1 and JSON (YAML is
not parsed). For OpenAPI, only one 2xx success response is supported, local
non-recursive references are supported, and `allOf`, free-form objects, tuple
arrays, boolean schemas, and non-string enums are rejected. `HEAD`, `OPTIONS`,
and `TRACE` operations are not client operations: strict generation rejects
them, and `skip_unsupported` counts them among the skipped operations like any
other unsupported construct. The manifest reader rejects `HEAD` and `OPTIONS`
methods explicitly. OpenAPI
`servers` and `security` schemes are not interpreted; pass the base URL and
authentication headers to the generated client. `requestBody` content must
include a JSON media type. A request body without a field name in OpenAPI is
exposed as the input field `body`. Operations without `operationId` use the
same method-and-path derivation as Keldstone manifests.

OpenAPI error responses become declared error variants from every numeric
3xx, 4xx, and 5xx response. The OpenAPI `description` is used as the error
title and `x-keldstone-error-type` is used as the Problem Details type URI when
present. This means an OpenAPI-generated client may include Keldstone's automatic
`400` Problem Details response in addition to the errors declared on a
manifest.

## Generated Rust API

For an operation named `getItem`, the generator emits:

- `GetItemInput` when the operation has path, query, header, or body inputs;
- `GetItemResponse` (or another rendered type) when the success response has a
  body;
- `GetItemError` when the route declares error statuses, otherwise methods use
  the shared `ClientError`;
- an async method `pub async fn get_item(&self, input: &GetItemInput)`.

Method names are lower snake case, type names are upper camel case, and input
field names are normalized to Rust identifiers. Collisions after
normalization, reserved generated method names, and colliding generated type
names fail generation instead of silently renaming API surface.
Collision diagnostics name the selected target's mapping (`Rust field` or
`Rust variant` for Rust; `Python field` or `Python enum member` for Python)
and fail generation without returning partial source.
Operation ids containing control characters are rejected, while tag whitespace
and control characters are collapsed before tags are rendered into generated
comments and docstrings, so contract metadata cannot terminate a generated
comment or inject source.

The client entry points are:

```rust
// No authentication headers.
let client = Client::new("https://api.example.com")?;

// Generic helpers: bearer token or an API-key header of your choice.
let client = Client::with_auth(
    "https://api.example.com",
    bearer_auth("token"),
)?;
let client = Client::with_auth(
    "https://api.example.com",
    api_key_auth("x-api-key", "key"),
)?;

// Combine helpers or add an arbitrary header.
let auth = bearer_auth("token").header("x-tenant", "acme");

// Use an HttpClient you configured yourself (timeouts, retries, limits, ...).
let client = Client::from_http_client(http_client);
```

`Auth` values are applied as default headers. Its `Debug` implementation lists
header names but redacts values. Transport errors and error responses never
include request headers, bodies, or full URLs.

Generated paths are relative, so a base URL must be configured. A base path is
preserved: a base URL of `https://api.example.com/v1` plus route `/items`
requests `https://api.example.com/v1/items`. Path parameter values are
percent-encoded (RFC 3986 unreserved characters are preserved; everything else
is escaped). Repeated query values are sent as repeated keys. Repeated header
values are comma-joined. Header values must be valid HTTP header values.

Each method requires the exact declared success status. Any other status is
handled as follows:

- declared statuses map to typed variants such as
  `GetItemError::NotFound(ProblemDetails)` or
  `CreateItemError::Conflict(ProblemDetails)`;
- undeclared statuses use `ClientError::Problem { status, problem }` (or the
  operation error's `Client(ClientError)` variant);
- transport and JSON decoding failures use `ClientError::Http(HttpClientError)`.

Error bodies are decoded as RFC 9457 Problem Details. When the body is not a
Problem Details document, the generated client synthesizes a minimal
`ProblemDetails` with the observed status and `about:blank` type. Duplicate
declared statuses collapse to one variant; unknown standard statuses use a
`HttpStatus<code>` variant name.

Optional fields are `Option<T>` and are omitted from JSON when `None`.
Repeated query fields are `Vec<T>` (or `Option<Vec<T>>`); repeated headers are
comma-joined. Request inputs do not validate manifest constraints, regexes,
formats, or `minimum`/`maximum` bounds client-side; the server remains
authoritative.

`deprecated` and `sunset` metadata is emitted in rustdoc; the generator does
not add a `#[deprecated]` attribute.

## Generated Python API

For an operation named `getItem`, the Python target emits:

- `GetItemInput` when the operation has path, query, header, or body inputs;
- `GetItemResponse` (or another rendered type) when the success response has a
  body; object models are dataclasses with `to_dict()` and `from_dict()`
  helpers;
- typed nested dataclasses, string enums (`str, Enum`), and `Union[...]` type
  aliases for untagged unions;
- `GetItemError` plus per-status subclasses such as `GetItemNotFoundError`
  when the route declares errors;
- a `Client` method
  `def get_item(self, input: GetItemInput) -> GetItemResponse`.

The generated module also exposes `ProblemDetails`, `ValidationIssue`,
`ClientError`, `Auth`, `bearer_auth`, `api_key_auth`, and the `Client` class.
The generated module is standalone; the rest of the Python file is the support
runtime for path encoding, JSON conversion, Problem Details decoding, and
header/auth handling.

```python
client = Client("https://api.example.com")
client = Client("https://api.example.com", auth=bearer_auth("token"))
client = Client.with_auth(
    "https://api.example.com",
    api_key_auth("x-api-key", "key"),
)
client = Client.new("https://api.example.com", timeout=10)

# Auth is immutable: helpers and .header() return new values.
auth = bearer_auth("token").header("x-tenant", "acme")
client = Client("https://api.example.com", auth=auth, timeout=10)
```

`repr(Auth)` lists header names but redacts values. `Client` methods are
synchronous and use `urllib` from the standard library. The Python target is
intentionally buffered JSON only: streaming, WebSocket, multipart, and cookie
handling are not generated.

Python behavior mirrors the Rust target for the shared subset:

- base URL paths are preserved, and generated operation paths are relative to
  them;
- path values are percent-encoded; query values use form encoding with repeated
  values as repeated keys; repeated header values are comma-joined;
- optional request bodies are omitted when `None`; required request bodies are
  encoded as JSON with `content-type: application/json`;
- the exact declared success status is required;
- success bodies decode into generated dataclasses, enums, and unions;
- declared error statuses raise the generated subclass, such as
  `GetItemNotFoundError`; undeclared statuses, transport failures, and decode
  failures raise `ClientError`;
- `ClientError` exposes `status` and `problem`; generated declared-error
  subclasses inherit from the operation's `<Operation>Error` base and
  `ClientError`.

```python
try:
    item = client.get_item(
        GetItemInput(item_id="a b/c", tags=[], x_trace="trace")
    )
except GetItemNotFoundError as error:
    print(error.status, error.problem.title if error.problem else None)
except ClientError as error:
    print(error.status, error.problem.title if error.problem else None)
```

Python naming rules:

- operation methods and input fields use lower snake case, enum members use
  upper camel case, and type names reuse the Rust generator's operation/type
  bases;
- Python keywords are suffixed with `_`, and leading digits are prefixed with
  `field_`, `call_`, or `Value`;
- collisions after normalization, collisions with generated client API names
  (`Client`, `ClientError`, `ProblemDetails`, ...), collisions with the
  generated `Client.new`/`Client.with_auth` methods, and object fields named
  `to_dict` or `from_dict` fail generation instead of silently renaming API
  surface.

Required dataclass fields are emitted before optional fields (optional fields
default to `None`) so the generated class is valid Python dataclass syntax.
Optional fields are omitted from JSON when `None`. JSON object fields use
their contract wire names. The generated `ProblemDetails` model uses
`type_uri` for the JSON `type` member and keeps `detail`, `instance`, and
`errors` optional/defaulted like the Rust model.

Python requests do not follow redirects; a `3xx` response is handled as an
error status so the declared success-status rule remains exact. Header names
and values are validated before the request, and `Auth` values are redacted
from `repr`. Response `content-type` is not enforced, response bodies are not
size-limited, and there is no client-side constraint validation. Failures to
read a response body or match the generated response schema raise
`ClientError` without echoing the response body.

### Python packaging status

This slice generates a standalone source module only. It does not publish a
Python distribution: there is no `pyproject.toml`, wheel, `py.typed` marker,
lockstep package version, or importable package name. Consumers vendor or
generate the module in their project. Follow-up packaging work would add a
Python package layout, typing metadata, versioning, an async/transport option,
retry and response-limit controls, and a supported Python version matrix.

## Command line

```sh
keldstone-client-gen \
  --input contract-manifest.json \
  --output-path src/api_client.rs

keldstone-client-gen --input openapi.json --output-path src/api_client.rs

# Generate the standard-library-only Python 3 module.
keldstone-client-gen \
  --input contract-manifest.json \
  --language python \
  --output-path src/api_client.py

# Fail CI when the checked-in client would change.
keldstone-client-gen \
  --input contract-manifest.json \
  --output-path src/api_client.rs \
  --check

# Generate from a full mixed app document, skipping WebSockets, streaming,
# non-JSON, and other unsupported operations.
keldstone-client-gen \
  --input openapi.json \
  --output-path src/api_client.rs \
  --skip-unsupported
```

The binary is built with the workspace:

```sh
cargo run -p keldstone-client-gen -- \
  --input contract-manifest.json \
  --output-path src/api_client.rs
```

Options:

- `--input <path>` reads a manifest v6 or OpenAPI 3.1 JSON file. Use `-` for
  stdin.
- `--output-path <path>` writes the generated module. Omit it, or pass `-`, to
  write to stdout.
- `--language <rust|python>` selects the output language. The default is
  `rust`, preserving existing invocations and generated Rust source. Use
  `python` for a standalone Python 3 module. `--language=<name>` is also
  accepted.
- `--check` compares regenerated output with an existing file without
  modifying it. It exits `1` when the file is missing or stale.
- `--skip-unsupported` keeps generating the supported buffered JSON operations
  in a mixed document instead of failing on WebSocket, streaming, non-JSON,
  multipart, cookie, or other unsupported operations. The skipped count is
  reported to stderr; stdout source output is unchanged. The default remains
  strict.
- `-h`/`--help` and `-V`/`--version` print help and the crate version.

For convenience, the first two positional arguments are accepted as input and
output when the corresponding flags are omitted. Exit codes are `0` on success,
`1` for generation/I/O failures or `--check` drift, and `2` for usage errors.

Generation is deterministic: routes, fields, and errors are sorted, no
timestamps or absolute input paths are embedded, and repeated runs produce
byte-identical output for both languages. Generated Rust source is formatted in
a rustfmt-compatible style; the test suite checks the fixture outputs with
`rustfmt --check` when rustfmt is available. Generated Python source is checked
with `python3 -m py_compile` when `python3` is available.

The npm package also installs a TypeScript generator binary named
`keldstone-client-gen`. When both binaries are on `PATH`, use
`cargo run -p keldstone-client-gen -- ...` to select this Rust generator.

## Library

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input = std::fs::read_to_string("contract-manifest.json")?;
    let generated = keldstone_client_gen::generate_client(&input)?;
    println!("{} operations", generated.operation_count());
    std::fs::write("src/api_client.rs", generated.source())?;
    Ok(())
}
```

Select the Python target explicitly, without changing the defaults:

```rust
use keldstone_client_gen::{Language, generate_client_with_language};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input = std::fs::read_to_string("contract-manifest.json")?;
    let generated = generate_client_with_language(&input, Language::Python)?;
    assert_eq!(generated.language(), Language::Python);
    std::fs::write("src/api_client.py", generated.source())?;
    Ok(())
}
```

Skip unsupported operations in a mixed application document:

```rust
use keldstone_client_gen::{GenerationOptions, generate_client_with_options};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input = std::fs::read_to_string("openapi.json")?;
    let generated = generate_client_with_options(
        &input,
        GenerationOptions {
            skip_unsupported: true,
        },
    )?;
    println!(
        "{} generated operations, {} skipped",
        generated.operation_count(),
        generated.skipped_operation_count()
    );
    std::fs::write("src/api_client.rs", generated.source())?;
    Ok(())
}
```

Public entry points:

- `generate_client(&str) -> Result<GeneratedClient, ClientGenError>` detects
  manifest v6 versus OpenAPI 3.1 from the top-level document and defaults to
  the Rust target.
- `generate_client_with_language(&str, Language)` selects the output language;
  `generate_manifest_v6_with_language` and
  `generate_openapi_31_with_language` select both format and language.
- `generate_manifest_v6(&str)` and `generate_openapi_31(&str)` select the
  format explicitly and keep the default Rust target.
- `generate_client_with_options(&str, GenerationOptions)` and
  `generate_client_with_language_and_options(&str, Language, GenerationOptions)`
  add the skip mode without changing any default. Matching
  `generate_manifest_v6_with_options`,
  `generate_manifest_v6_with_language_and_options`,
  `generate_openapi_31_with_options`, and
  `generate_openapi_31_with_language_and_options` entry points are available.
- `GenerationOptions { skip_unsupported: bool }` defaults to strict generation.
- `GeneratedClient` exposes `source()`, `into_source()`, `kind()`,
  `language()`, `operation_count()`, and `skipped_operation_count()`.
- `Language` has `Rust`, `Python`, `ALL`, `parse()`, `Default`, and implements
  `Display`; `InputKind` identifies the source format.
- `ClientGenError` exposes `message()` and implements `Display`/`Error`.

## Relationship to the TypeScript/OpenAPI workflow

The Rust, Python, and TypeScript generators consume the same artifacts: Rust
route contracts lowered into a manifest (v6 for this crate) or OpenAPI 3.1
produced by `App::openapi()`. The TypeScript generator remains the default
`keldstone client` path and supports the wider browser workflow, including
multipart bodies, streaming responses, WebSockets, and client-side constraint
validation. This crate is the narrower path for buffered JSON
service-to-service calls and does not change `keldstone client`. The Python
target is an additive, standard-library-only client for the same gated slice;
it is not published as a Python package.

These pipelines preserve the same contract semantics used by generated clients:
operation ids derive method/type names, input fields are flattened into one
input object, success must match the declared status exactly, and error bodies
are Problem Details. Authentication is generic in both Rust and Python
generators: security schemes are not mapped automatically, and the caller
supplies headers.
The Python generator uses the same generic authentication model and naming
semantics.

Typical generation from a Keldstone application:

```sh
cargo run -p your-app --bin export -- --manifest-v6 > contract-manifest.json
cargo run -p keldstone-client-gen -- \
  --input contract-manifest.json \
  --output-path src/api_client.rs

# Or use the OpenAPI exporter instead of the manifest exporter.
cargo run -p your-app --bin export -- --openapi > openapi.json
cargo run -p keldstone-client-gen -- \
  --input openapi.json \
  --output-path src/api_client.rs
```

## Testing

```sh
cargo test -p keldstone-client-gen
cargo clippy -p keldstone-client-gen --all-targets -- -D warnings
cargo fmt -p keldstone-client-gen -- --check
cargo doc -p keldstone-client-gen --no-deps
```

The test suite covers:

- deterministic generation, route canonicalization, and rustfmt cleanliness;
- manifest v6 and OpenAPI 3.1 parsing, including `$ref` resolution and
  operation id derivation;
- explicit rejection of unsupported inputs and name/path collisions;
- mixed OpenAPI and manifest fixtures that combine nullable query/header
  parameters, WebSockets, streaming, and non-JSON operations; strict generation
  rejects them, while `skip_unsupported` generates the buffered JSON subset and
  reports the skipped count for both Rust and Python;
- CLI `--check` drift, stdin/stdout modes, `--skip-unsupported` diagnostics on
  stderr, and exit codes;
- compiling generated clients in a temporary Cargo project with a path
  dependency on the workspace `keldstone-http-client` (the first attempt is
  offline);
- running generated clients against a local HTTP server, covering path/query/
  header encoding, base path joining, JSON bodies, bearer and API-key headers,
  declared error mapping, undeclared errors, and bodyless success responses.
- deterministic Python output, keyword, leading-digit, and reserved-name
  handling, snake/camel normalization, generated model/method/error shapes,
  and target-specific collision diagnostics;
- an optional Python integration check: when `python3` is available, generated
  manifest and OpenAPI modules are written to a temporary directory, compiled
  with `python3 -m py_compile`, and the manifest client is exercised against a
  local Python HTTP server covering path/query/header encoding, JSON bodies,
  optional-body omission, bearer/API-key headers, declared and undeclared
  errors, response decoding, Problem Details fallback, and auth repr redaction.

The Python integration test is skipped with a diagnostic when no `python3` (or
`PYTHON` override) is available, so the crate still builds and tests on hosts
without a Python runtime. GitHub Actions' Ubuntu images include `python3`, so
the integration path runs in this repository's normal CI test job; it needs no
`pip` packages and creates no Python project files. No extra CI setup is
required beyond having `python3` on `PATH`.

The runnable usage example lives under `examples/python/`. Generate its client
module first:

```sh
cargo run -p keldstone-client-gen -- \
  --input examples/python/widgets-manifest.json \
  --language python \
  --output-path examples/python/widgets_client.py
python3 examples/python/usage.py http://127.0.0.1:8080
```

## Current limitations

- Manifest v6 only; old manifest versions are rejected rather than upgraded.
- No multipart, forms, streaming, WebSockets, cookies, or server generation.
- No raw-route operations; OpenAPI `HEAD`, `OPTIONS`, and `TRACE` operations and
  manifest `HEAD`/`OPTIONS` methods are rejected in strict mode and counted as
  skipped with `--skip-unsupported`.
- No client-side constraint validation.
- No response `content-type` enforcement and no full JSON Schema runtime
  validation.
- No per-operation security-scheme mapping; authentication is caller-supplied.
- The Python target is a synchronous standalone module: no async client, no
  Python package/distribution, no redirect following, no response-size limit,
  no custom transport injection, no per-request headers or timeout override,
  and no retry/circuit-breaker configuration. Declared errors are exception
  classes rather than a Rust-style enum.
- Python object fields named `to_dict` or `from_dict` are rejected because they
  collide with generated model helpers.
- Python integer fields use unbounded `int` values; manifest/OpenAPI integer
  widths and format ranges are not enforced client-side, while the Rust target
  uses fixed-width integer types.
- OpenAPI: JSON only, local non-recursive refs only, no `allOf`, no mixed
  `properties` plus `additionalProperties` schema, one 2xx response per
  operation, no status range keys such as `4XX`, and error titles come from
  response descriptions.
- Non-default OpenAPI parameter styles/explode settings are not interpreted;
  arrays are emitted as repeated query keys and comma-joined header values.
- Advanced `HttpClient` options (timeouts, retries, response limits, SSRF
  policy, circuit breaker) are available by constructing the client with
  `Client::from_http_client`; the generated `with_auth` constructor only
  configures base URL and authentication headers.
