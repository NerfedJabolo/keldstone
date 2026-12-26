# ADR 0015: Wave 2 production web essentials

- Status: Accepted
- Date: 2026-12-26
- Scope: Post-M6 Wave 2 of the Rust framework roadmap
- Related: [ADR 0014](0014-wave1-routing-middleware-and-inputs.md)

## Context

Wave 1 added routing composition, typed inputs, tests, and error hooks. A
production web application still needs file delivery, cookies/sessions, CSRF,
authentication extractors, security headers, trusted-proxy handling, rate
limiting, and server-sent events. Those features must stay opt-in and must not
alter the default H1 static-GET allocation gate.

## Decisions

### Feature flags and dependencies

Wave 2 adds independent optional features:

- `static-files` — `bytes`, `httpdate`, `mime_guess`, Tokio `fs`/`io-util`;
- `cookies` — `cookie/signed` for signed cookies;
- `sessions`, implying `cookies`;
- `csrf`, implying `sessions` and adding `subtle`;
- `auth` — `base64`;
- `security` and `rate-limit` — no additional dependencies;
- `sse` — `bytes`.

The default dependency graph and HTTP/1.1 allocation budget remain unchanged.

### Known-length streaming responses

`Response::with_content_length` declares the length of a streaming body. The
HTTP/1.1 writer uses fixed-length framing and writes exactly the declared
number of bytes, erroring if the stream ends short or exceeds the hint. HEAD
advertises the declared length. HTTP/2 sends the content-length header while
keeping the body as a stream. Full and empty responses continue to derive
their length from the body.

### Static files

`StaticFiles` is a raw route handler. `App::serve_static` and
`Group::serve_static` register an exact-prefix route and a `{*path}` catch-all
route, so more specific API routes keep router priority over a root static
mount. The handler uses the decoded catch-all path (configurable parameter
name) and resolves files against a canonicalized root.

The service provides:

- GET and HEAD streaming with bounded 64 KiB chunks;
- strong ETag and Last-Modified validators;
- `If-None-Match` and `If-Modified-Since` `304` handling;
- single-range `206`/`416` handling (multiple ranges are served as full
  responses; `If-Range` is not implemented);
- configurable index files and opt-in SPA fallback;
- `.br`/`.gz` precompressed siblings selected from `Accept-Encoding` with
  `Vary: Accept-Encoding`;
- MIME type detection, `Accept-Ranges`, `Cache-Control`, and `nosniff`;
- canonical-root containment, parent-component/root-component rejection,
  NUL/backslash rejection, and symlink-escape rejection;
- 404 for missing files and 400 for malformed/traversing paths.

The root is canonicalized during construction, not per request. File reads and
metadata checks use Tokio filesystem APIs and never buffer the whole file.

### Cookies

`CookieManager` parses request cookies into a request-scoped `CookieJar` stored
in typed extensions and writes its delta as `Set-Cookie` headers after the
inner pipeline. The shared handle uses brief synchronous locks and never holds
a lock across an await. A `cookie::Key` enables signed cookies through
`CookieJar::add_signed`/`get_signed`; plain jar operations remain available.

### Sessions

`Sessions` middleware uses a signed cookie to carry an opaque session id and a
pluggable async `SessionStore`. The included `MemorySessionStore` is capped
(4096 entries by default), removes expired records, updates last-seen times,
and evicts the oldest record when full.

The request-scoped `Session` extension exposes typed JSON get/set, remove,
clear, and destroy operations. Sessions are created lazily: a cookie and store
record are written only when the session becomes dirty. The default cookie is
`HttpOnly`, `SameSite=Lax`, `Path=/`, `Secure`, with a 24-hour absolute TTL;
every attribute is configurable. Session ids are regenerated when an incoming
cookie is valid but its store record is missing or expired.

### CSRF

`Csrf` is session-backed. Safe methods create/expose a token through the
`CsrfToken` extension. Unsafe methods require the configured header (default
`x-csrf-token`) to match the session token using constant-time comparison;
otherwise they return a 403 Problem Details response without running the
handler. `Sessions` must be registered outside `Csrf`.

### Authentication extractors

The `auth` feature adds `BearerToken`, `BasicCredentials`, and `ApiKey` input
types. They implement `Scalar`/`FromInput` so they work as header or query
fields in `#[derive(Input)]`. Basic credentials are base64-decoded and split on
the first colon. Debug output redacts secrets.

### Security and trusted proxies

`TrustedProxies` accepts an exact list of trusted peer IP addresses (plus a
loopback constructor), parses `X-Forwarded-For` from right to left skipping
trusted proxies, and parses `X-Forwarded-Proto`. It inserts `ClientIp` and
`ForwardedScheme` typed extensions only when the immediate peer is trusted.

`SecurityHeaders` defaults to:

- a restrictive Content-Security-Policy;
- HSTS on HTTPS/forwarded-HTTPS responses;
- `nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`,
  `Permissions-Policy`, and `Cross-Origin-Opener-Policy: same-origin`.

Builder methods can replace or remove the configurable policies and add custom
headers.

### Rate limiting

`RateLimit` is a fixed-window in-memory limiter with a bounded key map
(4096 entries by default). The key is a configured header (if present) or the
trusted/peer client IP. Responses carry `RateLimit-Limit`,
`RateLimit-Remaining`, and `RateLimit-Reset`; rejected requests return 429
Problem Details with `Retry-After`. The lock is never held across an await.

### Server-Sent Events

`Sse` turns a stream of `SseEvent` values into a streaming HTTP response with
`text/event-stream`, `Cache-Control: no-cache`, and
`X-Accel-Buffering: no`. Events format multi-line data, event type, id, and
retry fields. Optional keep-alive comments terminate when the event stream
ends and use `tokio::select!` without unbounded buffering.

## Consequences

- Wave 2 adds no Node/TypeScript changes.
- Static files, cookies/sessions, CSRF, security headers, rate limits, and SSE
  are all opt-in and absent from the default request path.
- Session, cookie, and rate-limit stores are bounded by entry count; value
  sizes and multi-process stores remain application/backend responsibilities.
- CSRF is header-only and session-backed; trusted-proxy support uses
  `X-Forwarded-*` exact-IP trust, not RFC `Forwarded` parsing or CIDR policies.
- Streaming compression and request-body streaming remain later waves.
- No new performance-parity claim is made; static files use sized streaming
  response framing and the existing allocation gates remain in force.
