# ADR 0007: Schema metadata lowering and the generated TypeScript client

- Status: Accepted
- Date: 2026-12-25

## Context

ADR 0002 requires a narrow, Keldstone-owned client schema model, a deterministic
versioned manifest, and a generated TypeScript client without a Node.js
dependency in the server. It also requires unsupported constructs to fail
instead of being approximated.

Writing a second Rust type-introspection system would duplicate serde's
rename, tagging, and optionality rules. The implementation instead uses
schemars to generate compile-time metadata and lowers it into the manifest
model. The manifest, not schemars JSON Schema, is the compatibility surface.

## Decision

1. Schema-bearing Rust types derive `keldstone::JsonSchema`, a re-export of
   schemars. `Json<T>` and `Created<T>` require `T: JsonSchema`; the input
   derive captures schemas for path, query, and body field types. Raw responses
   and raw routes opt out of generated clients.
2. The manifest is exported without binding a socket through
   `App::contract_manifest` / `App::contract_manifest_json`. Only typed routes
   with both input and success-response schema metadata appear. HEAD and
   OPTIONS are excluded. GET routes with a body are rejected because fetch does
   not support a GET body.
3. Manifest format version 1 contains routes sorted by path and method, fields
   sorted by name, schema object fields sorted by name, and schema references
   resolved into inline schemas. The format is a Keldstone-owned discriminated
   union (`string`, `integer`, `number`, `boolean`, `null`, `enum`, `array`,
   `object`, `map`, `union`, `nullable`), not a JSON Schema document.
4. Schema lowering accepts only the model above. It rejects, with route and
   field context:
   - integers outside the JavaScript safe range (`int64`, `uint64`, `isize`,
     `usize`, and unspecified-width integers) unless represented as strings by
     an explicit custom schema;
   - untagged unions (schemars `anyOf` without a nullable wrapper);
   - maps with non-string keys (`patternProperties` / `propertyNames`);
   - recursive schema references;
   - free-form `Value`-like schemas, untyped additional properties, and
     unsupported JSON Schema keywords.
   Tagged serde enums (`oneOf`) become unions. `Option`/nullable wrappers become
   `nullable`, and the JSON Schema wrapper is removed from query/path field
   metadata according to the input parser's optional/repeated semantics.
5. Operation ids are derived deterministically from method and path (`GET
   /users/{id}` becomes `getUsersById`) unless the route declares
   `.operation_id("...")`. Ids are validated at registration. Duplicate ids are
   a manifest export error. Generated TypeScript method names use these ids.
6. The generator is `keldstone-client-gen` in the `keldstone-client` package. It
   reads a manifest, validates version 1 and the supported schema subset, and
   emits TypeScript that imports the package runtime. Generated inputs flatten
   path, query, and body contract fields into one input object; the body
   field's value is sent as the JSON request body. Query arrays are repeated
   parameters, path values are URL-encoded, and the client requires the exact
   declared success status.
7. The runtime uses the platform fetch API, has no Node.js dependency, and
   exports `KeldstoneError`. Non-success or malformed responses throw
   `KeldstoneError` with the HTTP status, an optional Problem Details object, and
   a parsed-JSON or raw-text fallback. Generated types are compile-time only;
   responses are trusted application data and are not runtime-validated.

## Consequences

- Client-visible Rust types must derive `JsonSchema`; unsupported types use a
  raw route or remain outside generated clients.
- Adding schema constructs requires updating the manifest model and both
  generators, not silently widening the consumer contract.
- Schema inlining makes manifests self-contained but verbose and rules out
  recursive types for now.
- Operation naming is deterministic and overridable; both methods and schema
  type names are collision-checked by the generator.
- Rust ↔ TypeScript end-to-end tests are part of the deliverable, and the
  manifest version is checked by the generator.

See ADR 0002 for the compatibility and error model, and ADR 0004 for the M4
release performance gate.

