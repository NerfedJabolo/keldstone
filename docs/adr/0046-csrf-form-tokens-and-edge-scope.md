# ADR 0046: CSRF form tokens and explicit multipart edge scope

- Status: Accepted
- Scope: CSRF form-token follow-up and documentation of deferred core edge
  cases

## Decisions

1. `Csrf` remains header-only by default. `.form_field("_csrf")` also accepts
   the session token from a buffered `application/x-www-form-urlencoded` body.
   The token is parsed without consuming the body, and `.max_form_bytes(...)`
   bounds parsing (default 64 KiB).
2. If the configured header is present it takes precedence and must match.
   Multipart, streaming, oversized, or otherwise non-URL-encoded bodies require
   a valid header. Safe-method token creation and `CsrfToken` exposure are
   unchanged.
3. Nested multipart file fields inside serde body structs are explicitly not
   implemented in this plan. Top-level `#[input(file)]` fields and the raw
   `MultipartForm`/`Upload` API remain supported. Supporting nested file fields
   needs a separate multipart-deserialization design and is tracked in
   `docs/limitations.md`.
