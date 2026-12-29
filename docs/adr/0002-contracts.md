# ADR 0002: Typed route contracts, schema model, and errors

- Status: Accepted
- Date: 2026-12-25

## Context

Keldstone's Rust API is typed context and schema-first rather than a thin wrapper
around wire requests. The same contracts need to produce a typed TypeScript
client without an intermediate OpenAPI layer. Validation must not require
interpreting a JSON Schema document on the request path, and generated client
types must not promise more or less than the server actually sends.

## Decision

1. A contract route combines a method, a path, and a typed input contract.
   Fields of the input contract declare their source: path, query, or a single
   JSON body. Registration validates that every captured path parameter has a
   matching contract field. The handler receives a typed context containing
   decoded inputs, application state, typed extensions, and raw request access.
2. Decoding, validation, and schema metadata are generated from the contract
   type at compile time. Validation is not a runtime JSON Schema interpreter.
   The initial runtime supports scalar and scalar-array path/query inputs with
   repeated-key encoding, one JSON body, and a small set of scalar constraints.
   Nested query-object encodings and non-JSON typed bodies are rejected.
3. A handler's success response type determines the success status and body
   shape. Schema-bearing response wrappers populate the client contract. Raw
   responses and streaming responses opt out. Outputs are trusted application
   data and are not re-validated on the request path.
4. Keldstone owns a narrow schema model: objects, arrays, listed scalars,
   optional versus nullable, enums, and discriminated unions. It is derived
   from the Rust type and checked against actual JSON serialization in tests.
   Anything outside the model is rejected at generation time rather than
   approximated. Untagged unions, non-string map keys, and integers outside
   the JavaScript safe range (unless explicitly encoded as strings) cannot
   appear in client-visible contracts.
5. A deterministic, versioned contract manifest is exported from an app without
   binding a socket. The TypeScript client generator consumes that manifest;
   the server has no dependency on Node.js. Only schema-bearing contract routes
   appear in generated clients.
6. Framework-generated errors use RFC 9457 Problem Details with the
   `application/problem+json` media type. Validation issues identify the input
   part and field with pointers and stable codes. Handlers may return custom
   error types through `IntoResponse`; client generation treats non-success
   responses as typed API errors with a Problem Details body or a raw fallback.
7. Raw routes are available for full response control and streaming. They do
   not appear in generated clients, and they are the escape hatch when a use
   case does not fit the typed contract model.
8. TypeScript handler contracts use Standard Schema in the Node adapter. They
   are a separate language binding, not a second definition of the Rust
   contract model.

## Consequences

- Proc macros become part of the public API in M2. The manual trait-level
  contract model is designed and tested first so macros emit a stable shape.
- The schema model has to be intentionally smaller than JSON Schema. Requests
  for unsupported features are answered with "use a raw route" or "add a
  schema implementation" rather than silently widening types.
- The manifest is a versioned compatibility surface between a Rust server and
  a generated client. It is not an OpenAPI document.
- Complex arbitrary Rust serialization must be represented by a manual schema
  implementation or stay on a raw route.

See the approved delivery plan for the generated client and Node adapter
milestones. Related: ADR 0005 (Node adapter boundary).

