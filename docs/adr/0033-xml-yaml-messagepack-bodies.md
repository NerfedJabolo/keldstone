# ADR 0033: XML, YAML, and MessagePack bodies

- Status: Accepted
- Date: 2026-12-26
- Scope: Optional typed request/response serialization formats
- Related: [ADR 0032](0032-openapi-ui-presets.md)

## Context

Typed body contracts covered JSON, URL-encoded forms, and multipart forms.
Some integrations require XML, YAML, or MessagePack, but adding those parsers
to the core dependency graph would burden applications that only use JSON.
Generated TypeScript clients also do not support these formats yet, and their
schemas are only approximately described by JSON Schema.

## Decisions

- Add independent opt-in features `xml`, `yaml`, and `messagepack` to `keldstone`
  and keep them out of `batteries`. Add `BodyFormat::{Xml, Yaml, MessagePack}`
  to the shared contract enum and Input derive spellings (with `msgpack` as an
  alias for MessagePack).
- Decode with maintained crates: `quick-xml` for XML, `yaml_serde` for YAML,
  and `rmp-serde` for MessagePack. No format parser is hand-written.
- Harden parsing: XML must be UTF-8, rejects `<!DOCTYPE`/`<!ENTITY`, uses only
  predefined entities, and limits nesting to 64; MessagePack limits depth to 64
  and rejects trailing bytes; YAML uses its parser's bounded nesting. All
  formats remain bounded by the engine's request-body limit and report `#/body`
  issues.
- Add `Xml<T>`, `Yaml<T>`, and `MessagePack<T>` response wrappers requiring
  `Serialize + JsonSchema`. They set the corresponding content type and add a
  `media_type` field to `ResponseContract` so OpenAPI response content uses the
  real media type. Request media types come from `BodyFormat::media_type`.
- OpenAPI still uses JSON Schema for the payload schemas; this is documented as
  an approximation. Manifest export rejects XML/YAML/MessagePack request bodies
  and non-JSON response wrappers so generated clients never receive a contract
  they cannot encode/decode.

## Consequences

- Applications can opt into structured formats without adding dependencies to
  the default build or `batteries`.
- OpenAPI describes the correct media types; generated clients fail at manifest
  export rather than at runtime for unsupported formats.
- Rich XML/YAML schema fidelity and client generation for these formats remain
  future work.
