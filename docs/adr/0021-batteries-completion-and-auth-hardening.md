# ADR 0021: Batteries completion and auth hardening

- Status: Accepted
- Date: 2026-12-26
- Scope: Post-M6 batteries gaps, auth integrations, and protocol limits
- Related: [ADR 0019](0019-wave5-follow-up-hardening.md), [ADR 0020](0020-http3-over-quic.md)

## Context

The Wave 5 follow-up left several production gaps in the opt-in batteries
surface: only gzip response compression, JSON-only typed bodies, fixed-window
rate limiting, no dynamic cache or idempotency helpers, exact-IP proxy trust,
absolute-only sessions, no SSE replay, no JWT/password/authorization
integrations, and no explicit OpenAPI security metadata. HTTP/3 also remained
limited to a minimal request/response surface. These gaps were planned as
additive features without changing the default request path or the lean
default dependency graph.

## Decisions

### Content handling

- Response compression supports gzip, deflate, Brotli, and Zstandard. Codecs
  are opt-in through `compression-brotli` and `compression-zstd`; gzip remains
  the default policy. Streaming compression and quality negotiation are
  supported.
- `request-decompression` decodes request bodies before input decoding with a
  configurable decoded-body limit, rejects stacked/unknown encodings, buffers
  or streams bounded output, and removes `Content-Encoding`/`Content-Length`
  from the semantic request header view. The original encoding is recorded in
  a request extension.
- Typed form bodies use `#[input(body, format = "urlencoded" | "multipart")]`.
  URL-encoded forms use `serde_html_form`; typed multipart forms accept text
  fields through `multer` and reject file parts. File uploads remain on the
  existing `MultipartForm`/`Upload` API. Manifest v2, OpenAPI, and the
  TypeScript client carry the body format and flat form schema restrictions.

### Middleware and stores

- `response-cache` adds a bounded in-memory response cache, weak ETag
  generation, `If-None-Match` conditional responses, configured Vary keys,
  and conservative bypass rules for authenticated/cookie requests,
  `Set-Cookie`, private/no-store responses, streaming bodies, and oversized
  responses. Redis support is available through `keldstone-redis` feature
  `response-cache`.
- `idempotency` implements `Idempotency-Key` semantics: 400 for missing or
  malformed required keys, 409 with `Retry-After` for in-flight requests, 422
  for fingerprint mismatches, replay of completed responses with an
  `Idempotent-Replayed: true` extension, and 503 on store failures. Keys are
  scoped by an explicit scope or the verified principal subject. Memory and
  Redis stores are provided. Streaming or oversized responses are rejected
  instead of being replayed.
- Trusted proxies accept exact IPs, CIDR networks, RFC 7239 `Forwarded`, and
  legacy X-Forwarded headers as a fallback only when `Forwarded` is absent;
  malformed RFC chains fail closed.
- Sessions add sliding expiration and previous-key rotation. Cookies verified
  with a previous key are re-signed with the current key.
- SSE adds a bounded `SseEventLog` and `Last-Event-ID` parser helper.
- Rate limiting adds sliding-window-counter and token-bucket policies in the
  memory backend. The public store trait gained a defaulted extended-policy
  method so existing custom fixed-window stores remain source-compatible.
  Unsupported algorithms fail safely; store I/O failures remain fail-open.

### Auth and authorization

- A core `authorization` feature provides verified `Principal` metadata, an
  asynchronous `Authorizer` trait, default-deny guards for authenticated,
  role, and scope checks, and safe 401/403 Problem Details.
- `keldstone-auth-jwt` uses `jsonwebtoken` 12 (aws-lc-rs) and `reqwest`/rustls
  for static or remote JWKS validation, with explicit algorithm allowlists,
  issuer/audience/expiry checks, token-size limits, cache refresh controls,
  and middleware that installs `Principal` and verified claims. Embedded
  `jwk`/`jku` headers are rejected and remote JWKS requires HTTPS unless
  explicitly overridden for isolated tests.
- The optional `oidc` feature adds `openidconnect`-based provider discovery
  and ID-token validation. It filters provider-advertised symmetric/none
  algorithms, requires HTTPS unless explicitly overridden for tests, verifies
  expected nonces, and maps verified provider-specific claims into the same
  `VerifiedJwt`/`Principal` shape. The `TokenVerifier` trait lets
  `JwtAuthentication` accept either local JWKS or OIDC verification.
- `keldstone-auth-password` uses the RustCrypto Argon2 implementation with
  Argon2id defaults (19 MiB, 2 iterations, 1 lane), PHC output, random salts,
  constant-time library verification, bounded password input, and
  blocking-pool async APIs.
- `keldstone-authz-casbin` provides an optional Apache Casbin `Authorizer`
  adapter; policy lifecycle and model/adapter selection remain
  application-owned.
- Explicit OpenAPI security schemes (HTTP bearer/basic, API key, OAuth2 flows,
  OpenID Connect, and a raw escape hatch) and per-route requirement
  alternatives are supported. Explicit metadata replaces inferred extractor
  security; unknown scheme references are export errors.

### Protocol and Redis limits

- HTTP/3 continues to exclude WebTransport, extended CONNECT, and server push.
  Safe-method 0-RTT is opt-in and defaults off.
  `Alt-Svc` is available as a passive response middleware; it does not
  discover the public hostname or UDP endpoint.
- Buffered request trailers are exposed through `Request::trailers` and
  `RawRequest::trailers` on HTTP/1.1 chunked, HTTP/2, and HTTP/3. Streaming
  request trailers are not exposed. Response trailers are emitted on chunked
  HTTP/1.1, HTTP/2, and HTTP/3 responses with unsafe trailer fields filtered.
- WebSocket `permessage-deflate` is available through the opt-in
  `websocket-deflate` feature. Soketto's 0.8.1 deflate codec failed local
  round-trip validation, so Keldstone uses Soketto framing with `ws-pmd` for
  RFC 7692 negotiation and DEFLATE codecs. The original Tungstenite managed
  API remains unchanged and does not negotiate extensions.
- Redis-backed session, idempotency, response-cache, and rate-limit stores
  are provided. The Redis rate-limit store implements fixed-window,
  sliding-window-counter, and token-bucket algorithms with server-time Lua
  scripts.
- Interactive OAuth/OIDC login and authorization-server behavior remain out of
  scope; the `oidc` feature validates ID tokens but does not implement an
  authorization-code flow.

## Consequences

- Existing defaults remain unchanged: gzip-only compression, buffered request
  bodies, JSON typed bodies, and the lean default dependency graph.
- New functionality is additive and feature-gated; security-sensitive auth
  code is delegated to maintained crates rather than hand-written primitives.
- The remaining protocol items are explicit limitations rather than silent
  approximations, and the HTTP/1.1 allocation gate remains the default path.
