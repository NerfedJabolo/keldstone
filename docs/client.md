# Typed TypeScript client

## Rust and Python client generators

`keldstone-client-gen` is a separate opt-in crate and CLI for teams that want a
typed Rust or Python client. It reads manifest v6 or OpenAPI 3.1 JSON and
generates typed request/response structs and Rust async methods targeting
`keldstone-http-client`, or a standalone stdlib-only Python module with
dataclass models and synchronous `urllib` methods. The supported subset is
path/query/header parameters, buffered JSON, declared errors, base URL
configuration, and bearer/API-key helpers. Use `--language rust|python`, plus
`--output-path` and `--check`, to keep generated code in sync in CI. Nullable
query and header parameters are generated as `Option<T>` and omitted when
`None`. `--skip-unsupported` can generate the buffered JSON subset of a mixed
document by omitting WebSocket, streaming, multipart, and other unsupported
operations; strict generation remains the default. Multipart, streaming,
WebSocket, cookies, and server generation are deferred for generated clients;
the TypeScript/OpenAPI workflow below remains fully supported.
Operation ids containing control characters are rejected, and tags are
normalized before they are rendered into generated documentation. `HEAD`,
`OPTIONS`, and `TRACE` operations are not client operations: strict OpenAPI
generation rejects them, and `--skip-unsupported` counts them as skipped.

The client pipeline has three parts:

1. Rust route contracts and schema-bearing response wrappers.
2. A deterministic, versioned contract manifest exported without a socket.
3. A generated TypeScript client backed by the `keldstone-client` runtime, for
   manifest versions 1 through 6.

The server has no Node.js dependency. The generator runs in Node.js and consumes
only the manifest.

## Workflow

With a Rust app that has schema-bearing routes:

```rust
let json = app.contract_manifest_v2_json()?;
std::fs::write("contract-manifest.json", json)?;
```

The repository's [contract API example](../crates/keldstone/examples/contract_api.rs)
implements this as a command:

```sh
cargo run -p keldstone --example contract_api -- manifest-v2 > contract-manifest.json
cargo run -p keldstone --example contract_api -- manifest > contract-manifest-v1.json
```

Generate and use the client:

```sh
keldstone-client-gen contract-manifest.json src/api-client.ts
```

The `keldstone` CLI wraps this generator and the starter export convention:

```sh
keldstone client src/api-client.ts
```

To fail CI when the checked-in client no longer matches the manifest:

```sh
keldstone client --manifest-v6 --check src/api-client.ts
keldstone client --manifest-v6 --watch src/api-client.ts
```

`--check` regenerates into a temporary file, compares it byte-for-byte without
modifying the checked-in file, and exits nonzero when the file is missing or
stale. `--watch` polls the manifest (or project exporter inputs) and
regenerates the output path when the source changes; it cannot be combined with
`--check`.

See the [CLI guide](cli.md) for generator resolution and fallbacks.

```ts
import { createClient, KeldstoneError } from "./api-client.js";

const api = createClient({ baseUrl: "https://api.example.com" });
const user = await api.getUser({ id: 1, tags: ["staff"], verbose: true });

try {
  await api.getUser({ id: 0 });
} catch (error) {
  if (error instanceof KeldstoneError) {
    console.error(error.status, error.problem?.title, error.problem?.detail);
  }
}
```

`keldstone-client-gen` is the `bin` entry of the `keldstone-client` package. The
generator is also available programmatically:

```ts
import { generateClient } from "keldstone-client/generate";
```

## Schema metadata in Rust

Type-level parsing stays in Rust. Schema metadata is an additional compile-time
artifact, not a runtime JSON Schema interpreter.

- `#[derive(keldstone::JsonSchema)]` on response body types, body input types,
  and any custom scalar/enum used by path or query fields.
- `Json<T>` and `Created<T>` require `T: JsonSchema` and declare a 200 or 201
  success response. `NoContent` declares 204 with no body.
- `#[derive(Input)]` emits path, query, header, cookie, and body schema
  metadata alongside the decoder. Query/path optional and repeated flags come
  from the input parser, not from JSON Schema. Header/cookie fields and scalar
  constraints are included in manifest v2.
- Raw `Response` handlers, raw routes, and custom response wrappers without a
  response contract do not declare successful response metadata, so they are
  excluded from generated clients.
- HEAD and OPTIONS routes are not generated as client operations.

The generated client does not validate responses at runtime. Types describe
what the declared Rust response wrapper sends; the server is trusted to follow
its own contract.

## Manifest versions

`App::contract_manifest()` returns manifest version 1,
`App::contract_manifest_v2()` returns version 2, and
`App::contract_manifest_v3()` returns version 3,
`App::contract_manifest_v4()` returns version 4, and
`App::contract_manifest_v5()` returns version 5, and
`App::contract_manifest_v6()` returns version 6; JSON export is deterministic
in all. Version 3 adds multipart file fields and is required for file-bearing
routes; version 1 and 2 export reject those routes rather than dropping data.
Version 4 adds explicit response framing (`json`, `sse`, `ndjson`, `bytes`) and
media types. Version 5 adds route `kind` (`http`/`websocket`), typed WebSocket
message contracts, and typed NDJSON `requestStream` metadata. v1–v4 omit
WebSocket and streaming-input routes; v5 is required to generate clients for
those routes. Version 6 adds declared error responses plus route
`deprecated`/`sunset` metadata; generated client docs include those annotations
and each operation with declared errors gets a generated
`<Operation>ErrorStatus` union of the status codes. Error bodies remain the
shared `ProblemDetails` shape; per-error response schemas are not generated.
Generated buffered clients support JSON and form request bodies only: manifest
export rejects XML, YAML, and MessagePack route bodies and non-JSON buffered
response wrappers rather than emitting a contract the client cannot encode or
decode. SSE, NDJSON, and raw-byte response wrappers are supported in v4/v5.
Routes are sorted by path and method, input fields are sorted by name, and
object properties are sorted by name. Route order does not depend on
registration order. Version 3 adds a top-level `files` field array with
`kind: "file"` schemas; generated v3 clients type those fields as `Blob` (or
`Array<Blob>` for repeated fields) and include them in multipart `FormData`.

The top-level shape is:

```json
{
  "version": 1,
  "routes": [
    {
      "method": "GET",
      "path": "/users/{id}",
      "operationId": "getUser",
      "input": {
        "path": [
          {
            "name": "id",
            "optional": false,
            "repeated": false,
            "schema": { "kind": "integer", "format": "uint32" }
          }
        ],
        "query": [],
        "body": null
      },
      "response": {
        "status": 200,
        "body": { "kind": "string" }
      }
    }
  ]
}
```

Only typed routes that have both an input contract and a response contract
appear. The manifest's schema tags are:

`string`, `integer`, `number`, `boolean`, `null`, `enum`, `array`, `object`,
`map`, `union`, and `nullable`.

Version 5 adds:

- `kind`: `"http"` or `"websocket"`. WebSocket routes use logical method
  `"GET"` and replace `response` with a `websocket` object containing
  `clientMessage`, `serverMessage`, and `subprotocols`.
- `requestStream`: `{ "name": "body", "format": "ndjson", "schema": ... }` for
  typed streaming request routes; the handshake input has no body.
- HTTP routes retain `response`, `responseKind`, and `mediaType`. WebSocket
  routes omit those fields.

Generated v5 HTTP methods use `AsyncIterable<T>` for a `requestStream` body
field and stream it as NDJSON. Generated WebSocket methods return
`Promise<WebSocketConnection<ServerMessage, ClientMessage>>` (`In`, `Out`) and use the
runtime `webSocket` transport. Browser WebSocket cannot set custom headers;
use cookies or provide `ClientOptions.webSocket` with a custom factory.

Version 2 keeps the version-1 fields and adds:

- route `summary`, `description`, and `tags` (including tags inherited from
  route groups);
- `input.headers` and `input.cookies`, using the same field shape as `path` and
  `query`;
- a `constraints` array on every path/query/header/cookie field, with kinds
  `minimum`, `maximum`, `min_length`, `max_length`, `pattern`, `format`, and
  `in`.

The generator accepts manifest versions 1 through 6. Starter exporters and
`keldstone client` use version 2 by default; pass `--manifest-v3`,
`--manifest-v4`, `--manifest-v5`, or `--manifest-v6` to opt into multipart
file metadata, response-stream metadata, WebSocket/streaming-request metadata,
or declared errors/deprecation metadata. Older versions remain supported for
existing manifests. Generated input types include header/cookie properties,
and v2 constraints are checked client-side before the request is sent.

### Operation ids

Without an explicit id, a route gets a deterministic id from its method and
path, for example:

- `GET /users/{id}` → `getUsersById`
- `POST /users` → `postUsers`
- `PATCH /orgs/{org_id}/users/{user_id}` → `patchOrgsByOrgIdUsersByUserId`

Override one with:

```rust
app.get("/users/{id}")
    .input::<GetUser>()
    .operation_id("getUser")
    .handle(get_user)?;
```

Operation ids must be ASCII identifiers. Duplicate ids, including ids that
collide after type-name generation, fail manifest export or client generation.

## What lowering accepts and rejects

Schemars metadata is lowered into the narrow manifest model by inlining local
references. Supported shapes are:

- listed scalar string, integer (8/16/32-bit formats plus `int53`/`uint53`),
  number, boolean, and null;
- arrays with one item schema;
- objects with known fields and optional fields;
- string-keyed maps (`BTreeMap<String, T>`, `HashMap<String, T>`);
- string enums and tagged unions represented by serde `oneOf`;
- nullable wrappers and optional object fields.

The following are rejected at manifest export with the route and field in the
error message:

- 64-bit or pointer-width integers (`int64`, `uint64`, `isize`, `usize`, and
  unspecified-width integers), because TypeScript cannot represent their full
  range as `number`; use a 32-bit type, `SafeU53`/`SafeI53`, or an explicit
  string representation;
- untagged unions (schemars `anyOf` that is not a nullable wrapper);
- maps with non-string keys (`patternProperties` / `propertyNames`);
- recursive schemas;
- free-form `serde_json::Value`-like schemas, untyped additional properties,
  and unsupported JSON Schema keywords such as `allOf`;
- GET routes with a JSON body, because the Fetch API does not allow a GET body.

Conversions and constraints that are not part of the model (for example numeric
minimum/maximum annotations) are not validated by the generated client.

## Generated client behavior

For each manifest route, the generated module exports:

- an input interface when the route has path, query, or body fields;
- a response type when the success response has a body;
- an `ApiClient` interface and `createClient(options)`.

Input fields are flattened into one object. For a contract:

```rust
#[derive(Input)]
struct CreateUser {
    #[input(body)]
    draft: NewUser,
}
```

the client accepts `createUser({ draft: { name: "Ada" } })` and sends the
value of `draft` as the JSON request body. Path and query fields use their
contract names in the same input object.

- Query arrays are sent as repeated keys (`tags=a&tags=b`). `undefined` values
  are omitted.
- Path values are URL-encoded.
- JSON bodies are serialized and sent with `content-type: application/json`.
- Each method requires the exact declared success status (200, 201, 204, or a
  custom wrapper's status). A different status, including a different 2xx
  status, is an error.
- Non-success and contract-violating responses throw `KeldstoneError` with
  `status`, optional `problem` (RFC 9457 Problem Details), and `body` (parsed
  JSON when available, otherwise raw text).
- Client options accept `baseUrl`, a custom `fetch`, and default headers,
  optionally produced asynchronously per request. Per-call options accept
  `signal` and headers.
- For v2 header/cookie inputs, header values are set as headers (arrays append
  repeated values) and cookie values are assembled into a `Cookie` header.
- Present v2 field constraints are checked before `fetch`. Failures throw
  `ClientValidationError` with the field name; `minimum`/`maximum`,
  `minLength`/`maxLength`, `pattern`, `format`, and allowed-values constraints
  are supported. Array values use length constraints for the array and scalar
  constraints per element. Rust regex/filter details can be approximated
  client-side; the server remains authoritative.

Generated code imports the runtime from `keldstone-client`. The runtime uses the
platform fetch API, so the same client works in browsers and current Node.js
LTS releases. Generated modules re-export `KeldstoneError` and
`ClientValidationError`.

Manifest version 1 still omits scalar constraints and header/cookie fields, so
v1-generated clients rely on the Rust server for those checks. Manifest
version 2 includes the metadata and the generated client applies the local
checks above; the server still validates every request and returns a
`KeldstoneError` with a 400 Problem Details body on failure.

## Evidence and current limitations

The Rust manifest tests cover deterministic output, exclusion of raw/HEAD/OPTIONS
routes, operation id validation, and rejection of unsafe integers, untagged
unions, non-string maps, recursion, and GET bodies. The Rust/Python generator
tests accept `int53`/`uint53`, and TypeScript generator tests accept both while
still rejecting 64-bit and pointer-width formats. The workspace contract-safety
sweep checks manifest v2-v6, OpenAPI, AsyncAPI, and Rust/Python client
generation for each registered router and for a combined app; its checked-in
manifest snapshots are consumed by
`packages/client/tests/contract_safety.test.mjs` to cover TypeScript generation
for every router with an exportable manifest. Its current allowlisted contract
gaps (OAuth/SSO login and SAML login/metadata routes, and raw SCIM
routes) are recorded in
[limitations](limitations.md#rust-framework).

The TypeScript tests cover:

- runtime query/header/body/error behavior and v2 header/cookie/constraint
  handling;
- generated type shape (including v2 docs/header/cookie fields), validation
  failures, and method code;
- typechecking a consumer program against the generated client;
- execution of a generated client against an HTTP server;
- a full end-to-end call from generated v1 and v2 clients to the real Rust
  example server, using manifests emitted by that same Rust app.

The current client generator has these limitations:

- no generated operations for raw routes, HEAD, or OPTIONS;
- no schema references or recursive types (schemas are inlined);
- no runtime validation of response bodies;
- no incremental generation mode or watch mode;
- route-group tags are inherited in manifest v2 route tags; group prefixes are
  flattened into route paths and middleware behavior is outside the client
  contract.
