# Typed TypeScript client (v1.0)

The M3 client pipeline has three parts:

1. Rust route contracts and schema-bearing response wrappers.
2. A deterministic, versioned contract manifest exported without a socket.
3. A generated TypeScript fetch client backed by the `rustify-client` runtime.

The server has no Node.js dependency. The generator runs in Node.js and consumes
only the manifest.

## Workflow

With a Rust app that has schema-bearing routes:

```rust
let json = app.contract_manifest_json()?;
std::fs::write("contract-manifest.json", json)?;
```

The repository's [contract API example](../crates/rustify/examples/contract_api.rs)
implements this as a command:

```sh
cargo run -p rustify --example contract_api -- manifest > contract-manifest.json
```

Generate and use the client:

```sh
rustify-client-gen contract-manifest.json src/api-client.ts
```

The `rustify` CLI wraps this generator and the starter export convention:

```sh
rustify client src/api-client.ts
```

See the [CLI guide](cli.md) for generator resolution and fallbacks.

```ts
import { createClient, RustifyError } from "./api-client.js";

const api = createClient({ baseUrl: "https://api.example.com" });
const user = await api.getUser({ id: 1, tags: ["staff"], verbose: true });

try {
  await api.getUser({ id: 0 });
} catch (error) {
  if (error instanceof RustifyError) {
    console.error(error.status, error.problem?.title, error.problem?.detail);
  }
}
```

`rustify-client-gen` is the `bin` entry of the `rustify-client` package. The
generator is also available programmatically:

```ts
import { generateClient } from "rustify-client/generate";
```

## Schema metadata in Rust

Type-level parsing stays in Rust. Schema metadata is an additional compile-time
artifact, not a runtime JSON Schema interpreter.

- `#[derive(rustify::JsonSchema)]` on response body types, body input types,
  and any custom scalar/enum used by path or query fields.
- `Json<T>` and `Created<T>` require `T: JsonSchema` and declare a 200 or 201
  success response. `NoContent` declares 204 with no body.
- `#[derive(Input)]` emits path, query, and body schema metadata alongside the
  decoder. Query/path optional and repeated flags come from the input parser,
  not from JSON Schema.
- Raw `Response` handlers, raw routes, and custom response wrappers without a
  response contract do not declare successful response metadata, so they are
  excluded from generated clients.
- HEAD and OPTIONS routes are not generated as client operations.

The generated client does not validate responses at runtime. Types describe
what the declared Rust response wrapper sends; the server is trusted to follow
its own contract.

## Manifest version 1

`App::contract_manifest()` returns the typed `ContractManifest`; JSON export is
deterministic. Routes are sorted by path and method, input fields are sorted by
name, and object properties are sorted by name. Route order does not depend on
registration order.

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

- listed scalar string, integer, number, boolean, and null;
- arrays with one item schema;
- objects with known fields and optional fields;
- string-keyed maps (`BTreeMap<String, T>`, `HashMap<String, T>`);
- string enums and tagged unions represented by serde `oneOf`;
- nullable wrappers and optional object fields.

The following are rejected at manifest export with the route and field in the
error message:

- 64-bit or pointer-width integers (`int64`, `uint64`, `isize`, `usize`, and
  unspecified-width integers), because TypeScript cannot represent their full
  range as `number`; use a 32-bit type or an explicit string representation;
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
- Non-success and contract-violating responses throw `RustifyError` with
  `status`, optional `problem` (RFC 9457 Problem Details), and `body` (parsed
  JSON when available, otherwise raw text).
- Client options accept `baseUrl`, a custom `fetch`, and default headers,
  optionally produced asynchronously per request. Per-call options accept
  `signal` and headers.

Generated code imports the runtime from `rustify-client`. The runtime uses the
platform fetch API, so the same client works in browsers and current Node.js
LTS releases.

Server-side scalar constraints (`min`, `max`, `min_len`, `max_len` on Rust
path/query fields) are not encoded in manifest version 1 and are not enforced
by generated clients. The Rust server still validates them and returns a
`RustifyError` with a 400 Problem Details body.

Post-M6 Wave 3 adds additive manifest version 2 through
`App::contract_manifest_v2()` / `contract_manifest_v2_json()`. Version 2
includes path/query/header/cookie fields, field constraints, and route
summary/description/tags. The current Node/TypeScript client packages continue
to consume manifest version 1; v2 is available for a coordinated generated
client release.

## Evidence and current limitations

The Rust manifest tests cover deterministic output, exclusion of raw/HEAD/OPTIONS
routes, operation id validation, and rejection of unsafe integers, untagged
unions, non-string maps, recursion, and GET bodies.

The TypeScript tests cover:

- runtime query/header/body/error behavior;
- generated type shape, validation failures, and method code;
- typechecking a consumer program against the generated client;
- execution of a generated client against an HTTP server;
- a full end-to-end call from a generated client to the real Rust example
  server, using the manifest emitted by that same Rust app.

The current client generator has these limitations:

- no generated operations for raw routes, HEAD, or OPTIONS;
- no schema references or recursive types (schemas are inlined);
- no runtime validation of response bodies;
- no incremental generation mode or watch mode;
- no route-group or app-wide middleware metadata in the client contract; group
  prefixes are flattened into route paths.
