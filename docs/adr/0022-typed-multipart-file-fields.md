# ADR 0022: Typed multipart file fields

- Status: Accepted
- Date: 2026-12-26
- Scope: Typed multipart inputs and manifest v3
- Related: [ADR 0021](0021-batteries-completion-and-auth-hardening.md)

## Context

Typed multipart forms already decoded text fields via serde, while file uploads
used the raw `MultipartForm`/`Upload` API. That left a gap for forms that need
both typed validation and files, and prevented generated clients and OpenAPI
from describing file fields. The raw upload parser already had bounded memory
and temporary-file spooling, so file support should reuse those guarantees.

## Decisions

### Input surface

- Add top-level `#[input(file)]` / `#[input(file = "wire-name")]` fields.
- Supported shapes are `Upload`, `Option<Upload>`, `Vec<Upload>`, and
  `Option<Vec<Upload>>` through a public `FromFileInput` trait.
- Text fields remain in the serde body field. File fields are separate
  top-level input fields; the body field may be omitted for file-only inputs.
- A file field implies a `multipart` body format and conflicts with explicit
  JSON or URL-encoded body formats.
- File fields inside nested serde body structs are not supported in this
  revision.

### Parsing and lifetime

- The framework parses the buffered multipart body once into text metadata and
  bounded `Upload` values, reusing `MultipartLimits` and spooling.
- `Upload` becomes cheaply cloneable through an `Arc`; temporary storage is
  removed when its last clone drops.
- Singular file fields reject duplicate values; optional and vector fields
  accept missing values. Unknown file parts are parsed within the configured
  limits and ignored.
- `App::with_multipart_limits` configures typed multipart parsing; raw
  `MultipartForm` callers keep passing their own limits.

### Contracts and clients

- Add manifest version 3 with a `file` schema kind and a per-route `files`
  array. Versions 1 and 2 remain unchanged and reject file-bearing routes
  instead of silently omitting fields.
- OpenAPI request bodies merge file fields into object properties as
  `type: string`, `format: binary`; required and repeated semantics follow the
  input contract.
- `keldstone-client-gen` accepts manifest v3, emits `Blob` types for files, and
  spreads the text body plus file fields into a multipart `FormData` body. The
  runtime rejects file values for URL-encoded bodies.

## Consequences

- Forms can combine typed text fields and bounded uploads without a second raw
  request parse.
- Manifest v3 is additive; existing v1/v2 workflows are unchanged.
- Nested multipart file structures and per-field upload size metadata remain
  future work.
