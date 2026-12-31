# Limitations and non-goals

This page records the known limitations of the M6 Keldstone release, the Node
adapter TLS/HTTP2 follow-up, post-M6 Waves 1–5, and the follow-up transports.
The [M6 plan](m6-tls-http2-plan.md),
[framework guide](framework.md), [Node adapter guide](node-adapter.md), and
[HTTP/2 requirements](http2-requirements.md), plus
[ADR 0014](adr/0014-wave1-routing-middleware-and-inputs.md) and
[ADR 0015](adr/0015-wave2-production-web-essentials.md) and
[ADR 0016](adr/0016-wave3-openapi-metrics-and-docs.md) and
[ADR 0017](adr/0017-wave4-streaming-uploads-and-websockets.md) and
[ADR 0018](adr/0018-wave5-batteries-cli-and-integrations.md), remain the
detailed references. Follow-up gaps 3–8 are covered by
[ADR 0019](adr/0019-wave5-follow-up-hardening.md). HTTP/3 over QUIC is covered
by [ADR 0020](adr/0020-http3-over-quic.md). The batteries completion and auth
follow-up is covered by
[ADR 0021](adr/0021-batteries-completion-and-auth-hardening.md).
The 1.1 correctness foundations and SAML companion are covered by
[ADR 0058](adr/0058-one-point-one-correctness-foundations.md) and
[ADR 0059](adr/0059-saml-service-provider.md).

## Transport and protocol

- HTTP/1.1 cleartext remains the default. Native TLS, HTTP/2, and HTTP/3 are
  opt-in cargo features (`tls`, `http2`, `http3`).
- The TLS convenience API supports TLS 1.2 and 1.3, a default certificate,
  exact and single-label wildcard SNI, atomic certificate reload through
  `CertificateReloader`, and required client authentication with a supplied CA
  bundle through `TlsConfig::from_pem_with_client_ca` or
  `TlsConfig::from_reloader_with_client_ca`; reload affects new connections
  (including HTTP/2 and HTTP/3), while established connections keep their
  handshake certificate. Other client-verification policies require
  `TlsConfig::from_rustls`. TLS 1.0/1.1, 0-RTT, automatic OCSP fetching/refresh,
  and automatic certificate file watching are not provided; attach DER OCSP
  responses with `CertificateReloader::set_default_ocsp` and schedule
  `reload_*_pem_files` from deployment tooling.
- HTTP/2 is available over TLS with ALPN `h2`/`http/1.1` fallback, or as a
  prior-knowledge h2c listener. There is no protocol sniffing and no HTTP/1.1
  `Upgrade: h2c`.
- Server push, priority scheduling, plain CONNECT, and HTTP/2 request-trailer
  visibility for streaming bodies are outside the current surface. Buffered
  request trailers and response trailers are supported through the trailer
  APIs; streaming request trailers are not exposed. Extended CONNECT is used
  for HTTP/2 WebSockets when the `websocket-http2` feature is enabled; HTTP/3
  WebSockets remain unsupported. HTTP/1.1 WebSocket upgrades and opt-in
  streaming request bodies are Wave 4 features; opt-in request-body streaming
  also works on HTTP/2.
- A per-stream `header_read` timeout has no direct h2 equivalent. M6 accepts
  the slow-HEADERS gap with header-list, stream, connection, idle, and
  handshake limits; see [the accepted limitation](http2-requirements.md#accepted-limitation-slow-headers).
- With HTTP/2, a peer `RST_STREAM` cancels an already-running handler by
  dropping its pipeline future and stops response delivery; local body-limit,
  body-timeout, and transport failures still reach the handler. HTTP/3
  propagates remote stream termination while a streaming request body is being
  pumped, but cancellation after a fully completed request body is not
  observed, and buffered HTTP/3 handlers are not cancelled by peer stream
  termination. Cooperative `CancellationToken`s remain driven by handler
  timeout, panic, and streaming-response drop, not by peer FIN.
- HTTP/3 is served over QUIC/UDP on the same port as the TCP listener when
  configured. It requires TLS 1.3 and does not implement WebTransport,
  extended CONNECT, server push, advanced
  QUIC transport tuning, or informational responses (`Expect` receives 417).
  QUIC 0-RTT is opt-in and only `GET`/`HEAD`/`OPTIONS` early requests are
  dispatched; other early requests receive 425 Too Early. `Alt-Svc` is exposed
  as the passive `AltSvc` response middleware, but no hostname/UDP discovery
  is performed. No external HTTP/3 conformance suite has been run, and no
  HTTP/3 performance claim is made.
- TLS/HTTP2 performance parity is not measured or claimed. The M6.4 baselines
  and dedicated-host gate protocol are in place, but the gate has not been
  executed and no optimization/fallback pass is authorized.

## Rust framework

- Group middleware applies only to routes registered after the layer call and
  not to automatic OPTIONS, 404, or 405 responses; app-level middleware covers
  those cases. Route-scoped middleware runs after app/group middleware and
  before input extraction. Custom fallback/405 handlers and status handlers are
  app-wide, not path- or group-scoped; status handlers receive request metadata
  but not the request body.
- Input constraints cover numeric `min`/`max`, `String`/`Vec` length, and `in`
  allow-lists by default. `pattern`/`format` (email, UUID, IP) and nested
  `garde` body validation require the `validation` feature.
- Scalar constraints and header/cookie fields are emitted in manifest v2 and
  checked by the generated TypeScript client for the canonical metadata.
  Manifest v1 omits them, and the Rust server remains authoritative for all
  validation. Client checks are best-effort where Rust regex/format syntax
  does not translate exactly to JavaScript.
- Raw route handlers receive owned request snapshots rather than a borrowed
  zero-copy view.
- Request bodies are buffered by default. Streaming request bodies require
  `ServerConfig` opt-in and an explicit streaming raw route or the
  `streaming-input` typed NDJSON route; other typed/JSON bodies remain buffered.
  WebSockets are available over HTTP/1.1/TLS and, with
  `websocket-http2`, over HTTP/2 extended CONNECT; HTTP/3 WebSockets are not
  supported. Managed sessions support opt-in `permessage-deflate` extension
  negotiation through `websocket-deflate`; existing defaults remain
  uncompressed. Subprotocol selection and managed idle-timeout/heartbeat sessions are
  available. Streamed multipart files use
  bounded memory/temp-file spooling with named accessors and async reader
  access. Typed URL-encoded and multipart form bodies cover text fields;
  typed multipart inputs also support top-level file fields (`#[input(file)]`)
  with bounded spooling. File fields inside nested serde body structs are not
  supported, and file uploads can still use the raw `MultipartForm`/`Upload`
  API. Typed WebSocket routes use managed sessions; JSON text remains the
  default typed codec, and the opt-in `websocket-binary` feature adds
  MessagePack/raw-binary codec routes with bounded sizes. Typed managed and
  codec routes also support opt-in `permessage-deflate`; generated
  TypeScript WebSocket clients still speak JSON text. WebSocket
  `permessage-deflate` is available
  through the opt-in `websocket-deflate` feature on managed/typed routes and
  the raw `accept_deflate_with_options` / `DeflateWebSocket` API (Soketto
  framing with the RFC 7692 `ws-pmd` negotiation and codec layer). Managed
  defaults remain uncompressed until the additive route option is enabled.
  WebSocket handshakes are safe GET requests and do not validate `Origin`;
  cookie-authenticated WebSocket routes need an explicit application origin
  check.
- Request trailers are exposed after a buffered body (`Request::trailers`,
  `RawRequest::trailers`) for HTTP/1.1 chunked, HTTP/2, and HTTP/3. Streaming
  request bodies do not expose trailers because the body is not complete when
  the handler starts. Response trailers are available on chunked HTTP/1.1,
  HTTP/2, and HTTP/3 responses; framing, hop-by-hop, authentication, content
  metadata, and cookie fields are ignored in trailer sections. HTTP/1.0
  responses ignore trailers.
- Response compression supports gzip, zlib-wrapped deflate, Brotli
  (`compression-brotli`), and Zstandard (`compression-zstd`), with opt-in
  streaming compression and skipped SSE. Request decompression
  (`request-decompression`) is bounded and removes `Content-Encoding` from the
  semantic request headers; Zstandard decoding caps the frame window at the
  HTTP 8 MiB limit and Brotli uses its strict RFC 7932 decoder. Compression
  skips `206`/`Content-Range` responses and weakens strong ETags when it adds a
  coding. The default compression policy remains gzip-only.
- Static files support single and multipart byte ranges and `If-Range`; at most
  16 ranges are honored (larger or malformed headers are ignored as a full
  response), and unsatisfiable ranges are coalesced when at least one range is
  satisfiable. Directory listings are opt-in, root-confined, and HTML/URL
  escaped. Ranges are ignored when a precompressed `.br`/`.gz` sibling is
  selected. Precompressed siblings are assumed to be valid `.br`/`.gz` content.
- Sessions support absolute or sliding TTLs and a previous-key verification
  ring that re-signs old cookies with the current key. `MemorySessionStore` is
  in-process and bounded by entry count; Node also offers a generic
  `SqlSessionStore` for the Rust SQLx session table, while both the opt-in
  `keldstone-redis` crate and Node `Redis*Store` adapters provide Redis-backed
  shared stores. Each store uses one
  `ConnectionManager`; Redis Cluster and Sentinel discovery are not provided.
  CSRF is session-backed: the configured header is always accepted, and an
  optional buffered URL-encoded form field can be enabled. Multipart/streaming
  forms require the header. A safe anonymous request can create a session token
  to hold the CSRF secret, so deployments should configure session retention
  and cleanup and rate-limit cookie-less traffic.
- Trusted-proxy handling supports exact peer IPs, CIDR networks, RFC 7239
  `Forwarded`, and the legacy `X-Forwarded-For`/`X-Forwarded-Proto` fallback
  when `Forwarded` is absent; malformed RFC chains fail closed. Rate limiting
  supports fixed-window, sliding-window-counter, and token-bucket policies in
  memory and Redis. Custom stores that do not implement an extended policy
  return a safe 500, while storage I/O failures keep the existing fail-open
  behavior.
- SSE includes a bounded `SseEventLog` replay helper and `Last-Event-ID`
  parsing; handlers compose replay events with their live stream.
- `TestClient`/`TestServer` require the optional `testing` feature.
  `TestServer::connect_ws` also requires `websocket`; `TestServer::connect_sse`
  is available with `testing` alone and does not require the `sse` feature.
- OpenAPI export covers schema-bearing typed routes; raw routes, raw/text
  responses, and HEAD/OPTIONS routes are excluded. Security schemes are
  inferred for canonical `BearerToken`, `BasicCredentials`, and `ApiKey`
  input fields; custom auth types can declare explicit security schemes and
  operation requirements through `OpenApiInfo::security_scheme` and
  `TypedRouteBuilder::security`. The built-in docs page is a compact
  self-contained viewer rather than a full Swagger UI/Redoc replacement.
- Authorization adds verified `Principal` guards, JWT/JWKS verification,
  Argon2id password hashing, and an optional Casbin adapter in separate
  crates. Generic JWT validation supports issuer/audience/expiry checks and
  static or remote JWKS. The optional `keldstone-auth-jwt` `oidc` feature adds
  provider discovery and ID-token validation through `openidconnect`, with
  explicit nonce verification and safe asymmetric-algorithm filtering.
  Provider discovery responses are byte-capped, while token, userinfo, and
  OIDC JWKS payloads fetched through the upstream `openidconnect` client do not
  have a provider-level byte cap; configure trusted issuers and bound egress.
  Interactive OAuth/OIDC login flows and an authorization server are not
  included. The Node adapter provides equivalent JWT/JWKS/OIDC verification,
  bearer middleware, Argon2id password hashing, and Casbin route guards. The
  idempotency middleware uses buffered responses and supports memory, Redis,
  or SQLx stores; stored responses are not encrypted at rest, streaming
  responses and oversized responses are rejected rather than silently
  replayed, and the SQLx store uses wall-clock expiry plus manual/lazy purge.
  Store keys are versioned SHA-256 digests of namespace, scope, and key, so
  records created by earlier colon-concatenated releases are not replayed and
  expire under their original TTL. If a request future is dropped before the
  handler completes, its pending claim remains until `in_progress_ttl`;
  `abort_on_cancel(true)` releases it asynchronously (best effort, skipped
  after the in-progress lease expires). The deadline check and asynchronous
  abort are not atomic, so a delayed cleanup can still race a newly
  re-acquired claim after lease expiry.
- `keldstone-acme` is an optional experimental HTTP-01 provisioner. It uses
  `instant-acme` and a `CertificateReloader` and accepts a custom root CA PEM for
  private/Pebble directories; an env-gated Pebble integration test is provided.
  It does not automate renewal scheduling, account storage, port-80 serving,
  TLS-ALPN-01, or DNS-01.
- Flash messages (`flash`) are session-backed strings with per-direction count
  and byte bounds; they require `Sessions` outside `Flash`, and there are no
  message categories or cross-tab delivery guarantees.
- Request-limit middleware (`request-limits`) applies at the request pipeline;
  `BodyLimit` checks declared and buffered lengths and installs a byte budget on
  streamed request bodies, so bodies without `Content-Length` fail with
  `RequestBodyError::TooLarge` once the budget is read. Streaming raw handlers
  must propagate that error to obtain the 413 Problem Details response.
  `ServerConfig::limits.max_body_bytes` remains the global pre-read guard and
  hard outer bound.
- XML, YAML, and MessagePack typed bodies and response wrappers are independent
  opt-in features using `quick-xml`, `yaml_serde`, and `rmp-serde`. Parsing is
  depth/DTD/trailing-data hardened and bounded by the engine body limit, but
  OpenAPI schemas remain JSON Schema approximations and generated TypeScript
  clients reject these formats; manifest export rejects those routes.
- OpenAPI UI presets (Scalar/ReDoc/Swagger UI) load upstream assets from
  configurable URLs. `OpenApiDocs::script_integrity`/`style_integrity` add
  Subresource Integrity attributes, and `OpenApiDocs::nonce` adds CSP nonce
  attributes, but the presets do not bundle assets or configure CSP for the
  application; the default `SecurityHeaders` CSP blocks viewers until the docs
  route or app allows the required origins.
- Content negotiation is an opt-in helper extension (`negotiation` feature).
  Route builders support `produces`/`consumes` constraints, 406/415 rejection,
  `Vary: Accept`, and route-scoped `Accepted`; handlers remain responsible for
  selecting among multiple response representations.
- Manifest v1–v5 remain supported; manifest v6 adds declared error and
  deprecation metadata and is required by `keldstone-client-gen`. Version 2 adds
  header/cookie fields, constraints, and route summary/description/tags. File
  fields require manifest v3; v1/v2 export rejects file-bearing routes. Manifest
  v4 adds response framing/media metadata; v5 adds `kind`, `requestStream`, and
  WebSocket message contracts. Starter templates export v2 by default and
  v3/v4/v5/v6 through their flags; generated clients accept v1–v6. Group tags are
  inherited by later routes;
  group prefixes remain flattened into route paths.
- Manifest export and generated Rust/Python/TypeScript clients only accept
  JavaScript-safe integer formats. The supported formats are 8/16/32-bit
  integers plus the 53-bit `int53`/`uint53` formats emitted by
  `keldstone::SafeI53` and `keldstone::SafeU53`. Native 64-bit or pointer-width
  fields (`i64`, `u64`, `usize`) still require `SafeU53`/`SafeI53`, a
  `#[schemars(with = "...")]` schema override, or a string representation.
  Companion-crate HTTP timestamp fields carry explicit schema overrides so
  their native `u64` storage remains compatible; `keldstone-sqlx::Page::total`
  stays a native `Option<u64>` but exports the 53-bit schema via `SafeU53`.
  `routes` and `asyncapi` inspect the route catalog rather than requiring a
  full manifest, so unrelated REST schema errors do not block those commands.
- The nonpublished `keldstone-docs-examples` crate carries the recurring
  contract-safety sweep. It discovers public `*Router` types and checks route
  catalogs, manifest v2-v6, OpenAPI, AsyncAPI, and Rust/Python client generation
  against a checked-in route inventory. A combined application mounts every
  representative router that does not make manifest export fail, and its route
  catalog and manifests must equal the union of the individual fixture catalogs
  and manifests. Older manifest versions are checked against catalog-derived route
  sets: v2/v3 omit non-JSON responses and request streaming, v4 adds response
  framing but omits WebSocket and request streaming, v5 adds both, and v6 adds
  error/deprecation metadata. Version-specific failures require a reviewed
  allowlist entry. TypeScript generation is covered by a checked-in manifest
  snapshot consumed by `packages/client/tests/contract_safety.test.mjs`, which
  runs with the existing `pnpm --filter keldstone-client test`; the Rust sweep
  itself does not require Node. The passkey router's typed responses now
  participate in manifest v2–v6 and TypeScript snapshots. Recorded gaps: OAuth
  and SSO start/callback routes and SAML
  start/ACS/metadata routes have untyped `Response` handlers and produce no
  manifest operations; SCIM routes are raw handlers with no typed contracts. No
  registry fixture uses multipart file fields or NDJSON request streaming, so
  the TypeScript generator's manifest v3/v5 branches for those constructs are
  covered by the client package unit tests rather than by this sweep.
- Metrics are route-template Prometheus metrics held in-process; they are not a
  multi-process aggregation store. Readiness supports synchronous closures and
  asynchronous checks with a per-check timeout; the synchronous helpers report
  not ready while an async check is configured. OpenTelemetry metrics require
  the application to configure a global meter provider; no SDK or exporter is
  bundled. Tracing emits optional `keldstone.request` spans and
  completion events with method, raw path, matched route template, request-id,
  status, and latency fields; OpenTelemetry tracing requires a subscriber layer
  such as `tracing-opentelemetry`. `App::serve_metrics` mounts the Prometheus
  handler as a GET route.
- `batteries` is an opt-in meta-feature and pulls the complete web dependency
  surface. The CLI `dev` command watches project inputs and restarts by default
  (`--no-watch` keeps one-shot `cargo run` behavior). `new`
  supports the `api`, `web`, `full`, `stack`, and `fullstack` starters; the full
  starter runs its demo migration at startup.
- The optional `keldstone-panel` crate is embedded-only and snapshots the catalog
  and exports when mounted; mount it after application routes. Request history,
  WebSocket testing, saved requests/environments, and optional read-only jobs
  and mail views are available; there is no server-side log persistence, trace
  dashboard, or standalone CLI host yet. Access is loopback-only by
  default; local reverse proxies can make remote traffic appear local, so
  remote exposure needs explicit `allow_remote` plus an authorizer or app
  middleware. Browser JavaScript cannot set `Cookie` or forbidden headers, so
  cookie fields are informational and CSRF remains an application
  responsibility. Global `SecurityHeaders` users must allow the panel CSP with
  `RECOMMENDED_CSP`.
- `keldstone routes`/`openapi`/`client` rely on an explicit file or the starter
  `src/bin/export.rs` convention. Client generation requires Node.js and the
  `keldstone-client` CLI; starters export manifest v2 by default and v3/v4/v5/v6
  through their flags, while v1-v6 manifests remain accepted.
- `keldstone dev` watches the documented project inputs by polling and restarts
  the selected binary; it does not watch arbitrary sibling crates or
  environment values. `keldstone new --with-panel` mounts the panel only in
  debug builds. `keldstone client --check` still requires the Node generator.
- `keldstone-sqlx` is a pool/migration helper with an optional SQL-backed
  session store (`sessions` feature, fixed `keldstone_sessions` table, and
  `purge_expired()` cleanup); transaction policy remains application-owned.
  The `migrate` feature adds status/verify/rollback reporting plus a read-only
  startup drift guard; it never auto-applies migrations, inspects only the
  default `_sqlx_migrations` table, and cannot detect out-of-band DDL.
  The optional `telemetry` feature configures SQLx statement and
  slow-statement logging on connection options; it does not redact SQL text,
  install a logger, or change query execution. The `spans` feature adds
  explicit `QuerySpan`/`trace_query` instrumentation with safe default fields
  (no SQL text, parameters, credentials, or error messages), but SQLx has no
  global query hook, so there are no automatic query spans. The `readiness`
  feature adds pool saturation snapshots and a `SELECT 1` probe. It waits a
  brief grace window so a just-returned single-connection SQLite pool is not
  reported as transiently saturated, then skips the probe if still saturated;
  it does not register a health check or start a background probe.
  Generated starters include DB admin binaries. Drivers still require application-owned
  database setup. Optional `postgres`/`mysql` Cargo features enable env-gated
  driver integration tests. `keldstone-seaorm` is an optional SeaORM adapter;
  Diesel is not an official adapter.
  `keldstone-templates` is a thin response layer; template loading/reloading and
  asset pipelines remain application or reverse-proxy concerns.
- For HTTP/1.1, peer-FIN cancellation of an already-running handler is not
  implemented; when cooperative cancellation is enabled, handler timeout/panic
  and streaming response drop cancel the request `CancellationToken`.
- The generated client surface covers schema-bearing non-HEAD/OPTIONS routes;
  see the [client guide](client.md) for the supported schema subset.
- `ApiError` derive supports unit error variants/structs with static Problem
  Details metadata; dynamic details implement the trait manually. Manifest v6
  carries declared errors, and `keldstone contract diff` covers a conservative
  structural subset rather than every OpenAPI/JSON Schema change.
- `dev-errors` runs as a final App response stage, preserves custom status
  handlers that return `text/html`, and is loopback-first with a loopback `Host`
  check; it shows no request bodies, secrets, or stack traces. A local reverse
  proxy can make remote traffic appear loopback, so do not expose the page
  through an untrusted proxy. Source locations cover route registration
  (typed/raw routes), not handler body internals.
- `keldstone-stack` stores services by type without reflection; the optional
  `scope` feature adds explicit request-scoped extensions and the `lifecycle`
  feature adds ordered hooks/modules but no reflection-based global DI. Its
  optional `housekeeping` features only configure `keldstone-jobs` maintenance
  tasks: nothing starts automatically, in-process runners have no cross-instance
  deduplication, job-backed runners deduplicate slots but retain at-least-once
  execution, and cleanup APIs without a batch parameter can remove many rows in
  one run. Audit retention requires an explicit choice and per-job
  `JobOptions::retention` is not consulted by the job purge task.
  `keldstone-testkit` provides temp directories, service
  replacement, SQLite/migration fixtures, mail capture, redaction patterns, and
  an explicit scripted `MockUpstream`; `keldstone-clock` supplies deterministic
  clocks, while transparent external HTTP interception remains a follow-up.
- Wave-one trace propagation covers inbound requests, outbound HTTP, jobs
  (persisted `trace_parent`/`trace_state` fields and existing-schema ALTER
  migrations), notify, and telemetry. Clock injection covers API keys,
  webhooks, auth services (including OAuth pending state and passkey
  ceremonies), rate limits, core sessions, idempotency, response
  caching, jobs clients/backends/schedulers, signed storage URL handlers,
  the in-memory lease backend, cache, and core service tests. It is not
  universal: Postgres/Redis lease timing, the Redis cache store, and
  static-file metadata still read system or server time, and internal
  monotonic/protocol timers, entropy, and file-system timestamps remain outside
  the clock abstraction. The original SQL transaction job enqueue helpers keep
  their system-clock defaults; use the matching `*_with_clock` helper to enqueue
  with the injected client/worker clock.
  Generic `Input` derive has compile-pass/fail trybuild coverage.
- With the opt-in `keldstone-http-client` `ssrf` policy, hostnames resolve
  through the injectable `DnsResolver` (system resolver by default), every
  answer is validated, and the validated addresses are pinned into the
  connection resolver. Redirects are followed manually, bounded, and
  revalidated per hop; `https`-to-`http` downgrades are rejected;
  standard credential headers (`Authorization`, `Cookie`, `cookie2`,
  `Proxy-Authorization`, and `WWW-Authenticate`) are stripped on cross-origin
  redirects; and environment/system proxies are disabled while a policy is
  active. The policy is not an egress firewall: `allow_host`/`allow_private`
  exemptions also skip connection-time checks, custom credential headers are
  the application's responsibility, and the injected resolver is trusted.
  Clients without a policy keep reqwest's default redirect, DNS, and proxy
  behavior. The optional circuit breaker is per URL origin, and neither option
  is enabled by default.
- Account lockout is per-account and SQL lockout writes are last-write-wins;
  pair with edge/IP rate limiting. Step-up is opt-in per route, uses the
  server-side session; passwordless accounts can use email step-up, which
  requires the built-in service/routes (or equivalent prefix checks) and
  reuses magic-link tokens, mail delivery, and rate-limit guidance.
- `keldstone-auth-saml` implements SP-initiated SAML Web SSO only, with
  HTTP-Redirect `AuthnRequest`, HTTP-POST `SAMLResponse`, unsigned SP metadata,
  signed Response and/or Assertion validation, memory and SQLx stores, optional
  audit events, and admin routes. It does not support IdP-initiated SSO, single
  logout, artifact binding, ECP, encrypted assertions or NameIDs, SP-signed
  `AuthnRequest`s, SP signing/decryption keys, remote metadata fetching,
  metadata signature verification, group/role mapping, or UI. IdP metadata is
  trusted from the authenticated admin API; IdP and ACS URLs must be HTTPS
  except for loopback development hosts. The crate uses the pinned `samael`
  0.1.0 `sp` feature only, never SHA-1 or RSA PKCS#1 v1.5. Multi-instance
  deployments need a shared store and synchronized clocks; the SQLx pending
  table has no hard row cap, and there is no service-level fuzz target.
- `keldstone-auth-totp` and `keldstone-webhooks` ship in-memory stores plus optional
  SQLx stores; SQLite is covered by automated tests, while PostgreSQL/MySQL are
  compile/link checked and env-gated. TOTP secrets use a caller-managed
  32-byte key ring with key IDs, rotation/activation, and rewrap/retire grace
  support; retiring a key before all records are rewrapped intentionally makes
  those records unreadable. Webhook secrets are raw by default; stores can opt
  into AES-256-GCM encryption with a caller-held key ring, but encryption is
  not enabled implicitly, no KMS/auto-rotation is provided, and payloads,
  URLs, and jobs remain unencrypted. Webhook delivery is at-least-once and payloads are retained in
  delivery records; terminal delivery retention and dead-letter redelivery are
  explicit service APIs, not a background scheduler inside the crate (the
  optional `keldstone-stack` housekeeping bundle can schedule retention and
  reconciliation), and retention remains subject to concurrent-writer
  semantics. Delivery insertion and job enqueue are not one transaction; a
  delivery row left without a job id after cancellation or a failed update is
  recovered only by the explicit bounded `reconcile_pending_deliveries` sweep
  (unique-key deduplication is best-effort on MySQL jobs backends), optionally
  scheduled through that housekeeping bundle. Webhook endpoint URLs must use
  HTTPS unless the host is loopback or the application explicitly enables
  insecure public HTTP; the webhook client never follows redirects. Admin
  routes and authorization are application-owned. Custom webhook stores that do
  not override `list_deliveries_without_job_id` use a bounded newest-first
  fallback scan; high-volume stores with more than the fallback window of
  eligible rows should implement the oldest-first method.
- `keldstone-tower` is buffered-only and does not bridge streaming, WebSockets,
  gRPC, or trailers. `keldstone-flags` runtime reloads are in-process with no
  hosted control plane. `keldstone-cache` singleflight is process-local by
  default; the opt-in Redis coordinator adds fenced cross-instance cache-fill
  singleflight, but it is not a general-purpose lock, requires a shared Redis
  database and durable fence state, can lose a result after the guarded cache
  write (followers may re-run the loader), and does not fence invalidations.
  Redis stores target standalone deployments and Redis Cluster/Sentinel
  discovery is unsupported. `keldstone-lease` is not a workflow/queue and only
  protects consumers that enforce fencing tokens; `is_current` is advisory.
  `keldstone-i18n` has no ICU/plural/date engine and does not auto-localize
  framework-generated errors.
- systemd activation supports stream listeners only (no UDP/HTTP3); direct UDS
  binding does not remove stale paths. The Lambda adapter is buffered
  API Gateway v2/REST v1 only and provides no Lambda runtime loop. Organizations
  omit billing and automatic RLS claims; OIDC SSO, SAML Web SSO, and SCIM
  provisioning are provided by `keldstone-auth-sso`, `keldstone-auth-saml`, and
  `keldstone-scim`; organization rename, deletion, and ownership transfer are
  supported, but deletion only cleans `keldstone-orgs` tables, so applications
  must remove SSO, SAML, or SCIM state and register a deletion guard to fail
  closed while it remains; last owner checks are service-level snapshots.
  Binary WebSocket codec routes use
  uncompressed managed sessions, and generated TypeScript clients stay
  JSON-only. The Rust
  client generator covers buffered JSON operations only.
- `keldstone-auth-ui` covers email/password, verification, reset, magic-link,
  OAuth provider links, and passkey ceremonies against the auth routers;
  application-specific mail template wrappers remain follow-ups. The auth
  session companion sends a small generated HTML body alongside text. Browser
  WebAuthn and OAuth redirects are manual/operator-verified surfaces.
- `keldstone-tenancy` resolves and exposes tenant context but does not enforce
  SQLx row scoping. `keldstone-flags` supports static and runtime-reloaded
  in-process rules but has no hosted control plane. `keldstone-telemetry`
  configures tracing, an OTel tracer provider,
  OTLP/HTTP traces, OTLP/HTTP metrics, and OTLP/HTTP logs (trace/log batch
  processors run off the Tokio worker threads; `reqwest-blocking-client` is
  isolated on the batch thread); exporter shutdown is handled by the guard.
  The panel's optional Metrics view reads route-template metrics; it is not
  an external metrics backend.
- The panel's request history/timeline is bounded and metadata-only;
  browser-local saved requests/environments may contain headers/bodies.
  WebSocket testing, a read-only jobs view, a metadata-only mail activity
  view, and the optional Metrics view are included; a distributed trace/span
  store and historical/multi-process dashboards are not.
- `keldstone-auth-api-key` stores only secret digests and exposes current-user
  management routes; no admin key-issuance UI is included. `keldstone-audit`
  records safe application/auth events, not request bodies or secrets, and has
  additive query/retention/JSONL/CSV export APIs, but no built-in admin HTTP
  routes, tenant column, tamper-evidence, or legal-hold engine. `keldstone-http-client` is buffered-first and does not
  transparently intercept other clients. `keldstone-jobs` wakeups are hints for
  new enqueues on memory and PostgreSQL only; delayed/retry/lease-recovery work
  remains polling-bounded, and the PostgreSQL listener uses one dedicated
  connection per client. Queue concurrency and rate limits are claim-time
  policy enforced against shared backend state: every worker consuming a
  limited queue must configure the same limits, and pre-existing running Redis
  jobs are not counted toward the new concurrency limit until they finish or
  expire. Outbox events use the jobs table with at-least-once delivery; no
  exactly-once or workflow engine is provided. Unique-key deduplication is
  serialized across processes on PostgreSQL (advisory lock, PG 11+) and
  SQLite backend-owned enqueues, and compares MySQL keys as binary; MySQL
  cross-process deduplication remains best-effort without a schema-level
  reservation table.
- `keldstone generate` auto-registers routes in starter marker files;
  `--crud`/`--admin` require a stack/fullstack project with SQLite, and the
  generated admin page has no auth of its own. The asyncapi export is
  structural JSON, not a full AsyncAPI conformance validator.

## Node adapter

Full parity is now a committed program; the
[parity roadmap](node-parity-roadmap.md) and [ADR 0035](adr/0035-node-adapter-full-parity-architecture.md)
define the architecture and release gates. The items below are current
`keldstone-node` 0.2.0 limitations, not the final target.

- Request bodies are buffered by default; raw routes can opt into streaming
  request bodies (`bodyStream`) and multipart forms stream when they are not
  decompressed or already buffered by middleware. Typed buffered request bodies
  remain buffered. Streaming responses, SSE, content negotiation, CORS, security
  headers, trusted-proxy resolution, static files, cookie jars, sessions, CSRF,
  flash messages, cooperative cancellation tokens, rate limiting, auth
  extractors, principals and authorization guards, health checks, Prometheus
  metrics, request tracing, response caching, idempotency, explicit route
  contracts and manifest exports, OpenAPI 3.1 generation, OpenAPI HTML docs
  viewers, testing helpers, HTTP/1.1 and HTTP/2 extended-CONNECT WebSocket
  routes, buffered and opt-in streaming response compression, and buffered
  request decompression are available. Native preview HTTP/2 WebSocket
  forwarding and HTTP/3 trailer coverage remain documented exceptions. Optional OpenTelemetry
  metrics and request spans are available without bundling an SDK or exporter.
- The HTTP stack is Node's. Rust-engine-specific header limits, timeout phases,
  parser error codes, and HTTP/1.0 edge behavior do not carry over.
- TLS and HTTP/2 use Node's built-in servers and OpenSSL/HTTP/2 stack.
  Cleartext HTTP/2 is prior-knowledge h2c only; secure HTTP/2 enables HTTP/1.1
  ALPN fallback. HTTP/2 pseudo-headers are not exposed in `ctx.headers`.
- Node-native TLS certificate rotation uses `setSecureContext`; the native addon
  exposes reload APIs. The Node adapter remains a
  separate, intentionally narrower surface and does not automatically gain new
  Rust-server features.
- Node routes export contract manifests explicitly; client generation remains in
  `keldstone-client-gen`. The Node e2e test runs generated TypeScript clients
  against the Node contract fixture using the shared Rust/Node manifest fixture.
- Validator-specific issue codes and formats are normalized to `missing`,
  `duplicate`, `invalid`, `invalid_value`, `invalid_encoding`, `invalid_json`,
  or `invalid_body`, with messages and pointers preserved.
- The experimental N-API bridge under `crates/keldstone-node` is not a supported
  shipping surface. The fresh 0.5 native-engine spike lives in
  `crates/keldstone-node-native`; it is an opt-in prototype, not a shipped or
  prebuilt package. Its pinned `/json` gate missed the Node-native and Fastify
  baselines; [ADR 0036](adr/0036-node-adapter-native-transport-exception.md)
  keeps the native transport as an optional preview. Native HTTP/3 options are
  wired to the engine listener, but Node-side HTTP/3 client
  coverage is still pending. Native TLS supports SNI/wildcards, mTLS, OCSP
  response attachment with verified stapling, and certificate reload; the Node
  adapter provides an HTTP-01 `AcmeProvisioner` with an install callback for
  both Node-native and native TLS contexts.
- TLS/HTTP2 performance gates are pre-registered. A pinned shared-host
  diagnostic is recorded at
  [2026-12-26-node-tls-http2-shared-host-diagnostic.md](../benchmarks/results/2026-12-26-node-tls-http2-shared-host-diagnostic.md);
  no dedicated-host result or parity claim has been recorded.
- The Node adapter does not expose an HTTP/3/QUIC transport.

## Generated TypeScript client

- The generator consumes manifest versions 1 through 6. Version 2 adds
  generated header/cookie inputs, local constraint checks, and doc comments;
  version 3 adds multipart file fields and requires Blob-capable form handling;
  version 4 adds SSE/NDJSON/raw-byte response streaming; version 5 adds
  WebSocket clients and typed NDJSON request streaming; version 6 adds declared
  error-response metadata, deprecation/sunset docs, and per-operation error
  status unions. Older versions are retained for compatibility.
- No generated operations for raw routes, HEAD, or OPTIONS.
- Generated WebSocket clients require a platform `WebSocket` or
  `ClientOptions.webSocket` factory, exchange JSON text messages only, and
  require a custom factory for custom handshake headers or cookies in browsers.
- No schema references or recursive types; schemas are inlined.
- No runtime validation of response bodies.
- No incremental generation; `keldstone client --watch` polls a manifest or
  project exporter inputs and regenerates on change. Per-error response schemas
  are not generated (the shared `ProblemDetails` shape is used).
- `keldstone-client-gen` covers buffered JSON operations for Rust and, as a first
  multi-language slice, a standalone stdlib-only Python module. It is
  synchronous, ships no Python package/wheel, and excludes streaming,
  WebSockets, multipart, and cookies; the built-in self-contained OpenAPI docs
  viewer works offline, while third-party Swagger/ReDoc vendor bundles are not
  shipped.
- Route-group tags are inherited into manifest v2 route tags; route-group
  prefixes and middleware behavior are not part of the generated client
  contract.
- Any HTTPS, HTTP/2, or HTTP/3 behavior comes from the JavaScript runtime's
  `fetch` implementation, not a Keldstone-specific client transport layer.
