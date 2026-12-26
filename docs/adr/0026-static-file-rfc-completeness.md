# ADR 0026: Static-file RFC completeness

- Status: Accepted
- Date: 2026-12-26
- Scope: Static file ranges, If-Range, and directory listings
- Related: [ADR 0025](0025-content-negotiation.md)

## Context

The static-file handler covered validators, single ranges, precompressed
siblings, and root confinement, but served multiple ranges as a full response,
ignored `If-Range`, and had no directory listing. These are common static-host
needs and can be implemented without changing the route surface or weakening
path safety.

## Decisions

- Parse byte range sets into one, many, or unsatisfiable spans. At most 16
  ranges are accepted; malformed headers are ignored as a full response, while
  header sets with no satisfiable spans return 416 with `Content-Range: bytes
  */len`.
- Serve multiple satisfiable ranges as `multipart/byteranges` with a generated
  boundary, per-part `Content-Type` and `Content-Range`, a computed
  `Content-Length`, and a streaming body that seeks and reads only the selected
  intervals.
- Honor `If-Range` only for a matching strong ETag or Last-Modified date;
  weak/mismatched/invalid values or invalid dates fall back to the full
  representation. Existing `If-None-Match`/`If-Modified-Since` precedence is
  unchanged.
- Add opt-in `StaticFiles::directory_listing(true)`. Without an index file, a
  directory serves an HTML listing. Requests without a trailing slash get a 308
  redirect preserving the query string. Entry names are percent-encoded in
  links and HTML-escaped in text; entries whose canonical path leaves the root
  (including symlinks) are omitted; HEAD returns only headers.
- Keep listings disabled by default and keep the existing cache-control
  configuration. Listing responses include `nosniff` and never expose file
  contents or raw path fragments.

## Consequences

- Static hosts gain multi-range downloads, conditional range resume, and a
  safe opt-in directory index.
- Range parsing/streaming stays in the framework's existing response streaming
  path and does not require buffering files.
- Directory listings remain an application opt-in and do not add implicit
  behavior to existing mounts.
