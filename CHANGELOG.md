## 1.5.2 — 2027-01-01

### Added

- `RequestAuthority` is inserted into request extensions with the effective
  authority selected by the HTTP parser (HTTP/2/3 `:authority`, HTTP/1
  absolute-form target authority, or the validated `Host` header).

### Fixed

- The developer panel and `DevErrorPage` now use the effective request
  authority for host gating instead of preferring a conflicting `Host` header.
  HTTP/2 and HTTP/3 panel clients no longer need a redundant `Host` header when
  `:authority` is present, and HTTP/1.1 absolute-form requests cannot bypass
  loopback host checks with a conflicting `Host` value.

## 1.5.1 — 2026-12-31

### Added

- `scripts/bump_version.py` updates the shared workspace/crate versions,
  internal dependency versions, CLI/template/fixture references, current
  documentation snippets, and `Cargo.lock` in one command; narrative release
  documents remain a manual review step.

### Fixed

- `keldstone generate route --path` now validates the full Keldstone route
  pattern (ASCII path, no `?`/`#`/whitespace, valid `{param}` and final
  `{*catchall}` segments, unique parameter names) before writing source, so it
  cannot scaffold routes that fail when the application starts.
- `keldstone-mail` reserves the transport-managed `Date`, `Message-ID`, and
  `Received` headers against custom `Message::header` overrides.

## 1.5.0 — 2026-12-31

### Security

- Idempotency store keys are now a versioned SHA-256 of length-framed
  namespace, scope, and key, closing colon-delimiter collisions across scopes;
  the Node adapter uses the same v2 encoding.
- `ResponseCache` bypasses caching for credential headers and authenticated
  principals by default and partitions authenticated cache keys; API-key and
  custom credential-header callers no longer share responses. The Node adapter
  now matches this behavior and the Rust/Node `Cache-Control` directive rules.
  Cache keys use the v2 prefix; entries written by earlier releases are not
  read and expire under their original TTL.
- `TrustedProxies` and the panel/dev error gates canonicalize IPv4-mapped IPv6
  addresses; DevErrorPage requires a loopback Host (falling back to the
  request authority for HTTP/2/3) and TrustedProxies CIDRs normalize
  IPv4-mapped IPv6 prefixes; duplicate request cookies resolve first-wins;
  multipart spool files are created with mode `0600`.
- CORS rejects `Origin: null` and wildcard origins when credentials are
  enabled, in both Rust and Node.
- HTTP-client SSRF policy now blocks all special-purpose IPv4/IPv6 ranges,
  IPv4-embedded/NAT64/6to4/Teredo forms, benchmark/documentation ranges, and
  reserved address space, with hardened OIDC/JWT/SSO discovery and JWKS
  endpoints.
- Webhook customer endpoints require HTTPS unless loopback or explicitly
  opted out, redirects are disabled, and signed webhook traffic is no longer
  silently sent over plaintext public HTTP. Mail HTTP transport validates
  URLs, bounds timeouts, and disables redirects by default.
- Fixed UTF-8 boundary panics in fixed-byte error truncation across jobs,
  mail, notify, auth-session, auth-sso, and orgs; panel request-log truncation
  now truncates on a character boundary.
- Fixed job heartbeat/lease renewal surviving cancellation or handler panic,
  zstd decompression window limits, HTTP/3 header validation, signed-download
  and file response headers, and CLI/client-gen source injection paths.
- Sensitive auth, SAML, SCIM, OpenAPI, and metrics responses now emit
  `Cache-Control: no-store`/`nosniff`; auth UI prefixes are validated and
  escaped, and its recommended CSP/frame policy is exported.

### Added

- `IdempotencyConfig::abort_on_cancel`, `CircuitBreakerPolicy::max_origins`,
  `ResponseCacheConfig::credential_headers`, and additive OAuth/JWT/SSO
  provider policy/allowlist builders, including
  `ConfiguredOpenIdConnectProvider`.
- `WebhookDispatcher::allow_insecure_http`, explicit webhook delivery
  reconciliation APIs, atomic webhook endpoint/secret store helpers, and
  `Housekeeping::webhooks_reconcile`.
- `HttpTransport::try_new`, `HttpTransport::timeout`, `HttpTransport::client`,
  and auth UI prefix validation/recommended CSP.
- `StatusContext::authority` exposes the routing authority, including the
  HTTP/2 and HTTP/3 `:authority` pseudo-header.

### Fixed

- Mail now applies custom headers on SMTP and rejects control characters,
  quote/backslash ambiguous addresses, and unsafe attachment filenames; SMTP
  no longer drops attachments for text-only or HTML-only messages.
- Signed downloads now set `nosniff`, `Cache-Control: private, no-store`, and
  attachment disposition; static precompressed range/compression/ETag and
  HEAD representation metadata are corrected.
- Jobs enforce PostgreSQL/SQLite unique-key serialization where possible,
  compare MySQL unique keys as binary, and document the remaining cross-process
  MySQL dedupe limitation.
- CORS, CSRF, Accept, OAuth/passkey enumeration and clock, SCIM
  case-insensitivity, trace header, CLI scaffolding, doctor, CRUD, admin UI,
  and client-generator diagnostic fixes from the 1.3.0 audit remain covered.

## 1.4.0 — 2026-12-31

### Security

- `TrustedProxies` now derives the forwarded scheme from the same selected hop
  used for the client address, including mismatched
  `X-Forwarded-For`/`X-Forwarded-Proto` chains; leftmost spoofed proto values
  no longer influence HSTS or `ForwardedScheme`.
- `ResponseCache` rejects shared caching for qualified `private`, `no-store`,
  qualified `no-cache`, `max-age=0`, and `s-maxage=0` directives.
- Passkey `login/start` returns a uniform generic 401 for unknown and
  passkeyless accounts; passkey-enabled accounts still receive a challenge.
- SCIM attribute lookups (including `password` rejection) are case-insensitive.
- CSRF duplicate form fields/headers and invalid UTF-8 header values fail
  closed; Accept qvalues are validated against RFC 9110; DevErrorPage honors
  `text/html;q=0` and specificity.

### Added

- `OAuthClient::with_clock` and `PasskeyService::with_clock` for deterministic
  pending-state and ceremony expiry.
- Typed passkey start/challenge responses so passkey routers export manifest
  v2–v6 contracts and participate in the combined contract sweep and
  TypeScript snapshots, including WebAuthn extension inputs and credential
  client-extension results.
- `TraceContext::headers()` returns only non-empty trace headers; the legacy
  `header_pairs()` helper remains for 1.x compatibility and is deprecated.

### Fixed

- CLI identifier validation for `new` and generated routes/resources/jobs/
  mailers/tests now rejects Rust keywords, empty/digit-leading derived names,
  and generated type-name collisions; generated migration prefixes are
  strictly monotonic; `generate migration --down` works with SQLx 0.9 mixed
  migration directories; doctor treats absent optional config as skipped; CRUD
  scaffolding returns 404 for absent rows, 201 for creates, sets admin
  security headers, and surfaces fetch/HTTP failures in the admin UI; mailer
  subjects are humanized; release builds no longer warn about the debug-only
  panel dependency.
- Auth UI logout/passkey/form errors reuse visible on-page status elements
  instead of detached or nested nodes.

## 1.3.0 — 2026-12-31

### Added

- `keldstone-client-gen` now accepts nullable query/header parameters and
  exposes `GenerationOptions`, options-aware entry points, and a
  `--skip-unsupported` CLI flag for generating buffered JSON clients from mixed
  OpenAPI/manifest documents. `GeneratedClient::skipped_operation_count()`
  reports omitted operations.
- `keldstone-jobs` adds clock-aware transactional enqueue helpers
  (`enqueue_in_*_transaction_with_clock`, outbox
  `enqueue_*_transaction_with_clock`) and `JobClient::clock()`, so transactional
  enqueue timestamps and unique windows can share the client/worker clock.
- `keldstone-sqlx::Page<T>` now derives `Deserialize` as well as `Serialize`
  and `JsonSchema`.
- Verification additions: a 2020/2040 `ManualClock` epoch gate, manifest
  v2–v6 combined-app contract sweep with TypeScript snapshot coverage,
  middleware placement matrices, four new fuzz targets with `fuzz` feature
  gates, a packaged-consumer acceptance gate, a release-mode starter matrix,
  and additional graceful-shutdown/write-timeout abuse tests.

### Fixed

- `keldstone add` now places newly added dependencies inside the
  `battery-dependencies` marker region, preserves CRLF, and ignores decoy
  markers outside `[dependencies]`.
- Transactional job enqueue helpers now derive their unique-window lookup from
  the job's prepared timestamp instead of reading the clock a second time.
- Corrected clock-exception documentation that still listed SQLx
  session/idempotency stores, plus manifest-version and client-generator
  discoverability text.

## 1.2.0 — 2026-12-30

### Added

- Core handler ergonomics: `Ctx::into_parts()`/`CtxParts`, typed extension
  helpers (`extension`, `require_ext`, `require_ext_or`,
  `require_ext_cloned`), canonical `ProblemDetails` shorthand constructors,
  case-insensitive string/duplicate header accessors, and `TestServer`
  WebSocket/SSE client helpers.
- Opt-in `streaming-response` core feature with typed `NdjsonResponse` and
  `CsvResponse` helpers, including explicit after-header failure semantics.
- Allowlisted SQLx sort/filter policies (`SortPolicy`, `SortParams`,
  `FilterPolicy`, `FilterField`, `FilterOperator`) with bound filter values and
  `ORDER BY`/`WHERE`-clause application helpers.
- CLI onboarding: `keldstone add <battery>`, interactive `keldstone new
  --wizard`, battery metadata/marker regions, dev-only `.env` loading,
  companion migration generation with a checked-in inventory and drift guard,
  and a generated local dev-compose stack for PostgreSQL, Redis, Mailpit, and
  OTel Collector.
- `keldstone-panel` optional webhook, audit, feature-flag, and migration views,
  plus opt-in webhook redelivery and temporary flag overrides protected by
  loopback/authorizer checks, same-origin validation, and per-mount CSRF
  tokens.
- Jobs `maintenance` runner and the `keldstone-stack` `housekeeping` bundle for
  sessions, idempotency, SAML replay, audit retention, webhook retention, and
  terminal job cleanup.
- Billing/subscription webhook recipe and compile-tested `gallery -- billing`
  example, with exact-body signature verification, durable event ids,
  transactional outbox sync, and idempotent entitlements.
- Documentation: crate-selection and middleware-ordering guides, billing and
  benchmark guides, searchable site docs, and release-report/benchmark
  procedures.
- Project hygiene: contribution/security/code-of-conduct files, issue/PR
  templates, Dependabot configuration, stability policy, CI concurrency and
  cross-platform feature checks, cargo-hack checks, rustdoc warnings gates,
  and release artifact attestation.

### Changed

- CI and release documentation now describe the 1.2.0 workspace, project
  metadata, starter markers, and expanded feature matrix.
- Generated starter dependencies and CLI metadata point at the 1.2.0 release.

### Fixed

- `ProblemDetails` deserialization now accepts responses that omit the
  Keldstone-specific `errors` member, matching the serializer's output.
- Corrected feature-gated intra-doc links that failed default-feature rustdoc
  builds and the pre-existing ADR 0024 link target.

### Security

- Loopback panel mode now requires a loopback `Host` header in addition to a
  loopback peer, blocking DNS-rebinding access to panel metadata and mutation
  endpoints; remote deployments can pin hosts with `Panel::allowed_hosts`.
- Generated auth starters read `KELDSTONE_SESSION_KEY` (with a clearly marked
  debug fallback) and enable secure cookies in release builds instead of
  hardcoding a signing key or disabling secure cookies.
- `FlagStore::update` adds an atomic read-modify-write path used by panel
  overrides, avoiding lost updates against concurrent reloads; panel webhook
  errors now distinguish disabled/invalid endpoints from in-flight deliveries.
- CSV streaming docs and `neutralize_csv_formula` make spreadsheet formula
  injection an explicit, opt-in export concern; SSE test helpers reject
  control characters in request targets.
- Companion migration generation is documented as fresh-schema DDL;
  companion setup helpers remain required for additive upgrade steps.

## 1.1.1 — 2026-12-30

### Fixed

- `SqlxSessionStore` and `SqlxIdempotencyStore` now accept `with_clock` and use
  the injected clock for session expiry/cleanup, idempotency claims,
  completions, aborts, and cleanup. Passing the same clock to the middleware
  and store prevents historical test epochs from expiring every session.
- `check_pool_readiness` waits a brief 10 ms grace window before reporting
  `Saturated`, so a just-returned single-connection SQLite pool can be probed
  instead of producing a transient 503.
- Route-scoped middleware is recorded in `RouteMetadata` and the route
  catalog's additive `middleware` field, and `keldstone explain` prints it.
  Streaming route builders now preserve and apply route-scoped middleware.

## 1.1.0 — 2026-12-30

### Added

- New `keldstone-auth-saml` companion crate for per-organization, SP-initiated
  SAML 2.0 Web SSO on the pinned `samael` 0.1.0 `sp` feature. It includes IdP
  metadata import, SP metadata generation, memory and SQLx stores, audit hooks,
  one-time RelayState/request correlation, assertion replay protection, and
  admin/login routers. IdP-initiated SSO, SLO, artifact binding, encrypted
  assertions, SP-signed AuthnRequests, remote metadata fetching, and role
  mapping remain explicitly unsupported.
- `SafeU53`/`SafeI53` integer wrappers and the `uint53`/`int53` contract
  formats across manifest lowering, OpenAPI/AsyncAPI, and Rust, Python, and
  TypeScript client generation.
- Route-scoped middleware (`RouteBuilder::middleware` and
  `TypedRouteBuilder::middleware`) that runs before input extraction.
- Optional bounded cookie-jar mode for `TestClient`/`InProcessClient`.
- Asynchronous readiness checks with per-check timeouts on `Health`.
- Opt-in SQLx query spans (`spans`) and pool readiness (`readiness`) helpers
  with safe default fields and redaction guidance.
- Shared Redis login-lockout storage (`keldstone-redis` `auth-lockout`),
  distributed Redis cache singleflight, lease ownership checks, and queue-level
  concurrency/rate controls for jobs.
- A recurring contract-safety sweep in `keldstone-docs-examples` covering public
  routers, catalogs, manifests, OpenAPI, AsyncAPI, and client generation.

### Changed

- Deterministic clock injection for core sessions, idempotency, response
  caching, jobs scheduling, and signed storage URL handlers.
- HTTP/2 peer reset and HTTP/3 active-stream cancellation now drop the
  server-side handler future; local timeout/body-limit rejection behavior is
  preserved.
- Outbound HTTP client DNS pinning, connection-time policy validation, bounded
  manual redirects, scheme-downgrade rejection, and cross-origin credential
  stripping when an SSRF policy is configured.
- `keldstone-client` npm package version is 1.1.0 for the new manifest integer
  formats. The Node adapter remains experimental.

### Fixed

- Contract-safety gaps surfaced by the sweep: passkey `serde_json::Value`
  routes still cannot lower into manifest v6; OAuth/SSO/SAML browser start,
  callback, ACS, and metadata routes have untyped responses; and SCIM routes
  remain raw. These are recorded in the audit inventory rather than silently
  accepted.
- H3 cancellation after a fully completed request body remains a documented
  limitation of the current h3 server integration.

### Verification

- Full workspace tests (including the new crate), all-target/all-feature
  clippy, formatting, MSRV, cargo-deny, SemVer against 1.0.1, package manifests,
  starter smoke tests, contract-safety sweep, protocol conformance, generated
  clients, and release-check are required before publishing.
- Dedicated-host performance certification is intentionally out of scope.

## 1.0.1 — 2026-12-30

### Fixed

- `keldstone routes` and `keldstone asyncapi` now default to the route catalog.
  `routes` can inspect all routes even when an unrelated REST contract fails
  JavaScript-safe integer lowering; `asyncapi` only reports contract errors for
  the WebSocket and typed streaming routes it exports.
- Built-in HTTP timestamp schemas in `keldstone-orgs`, `keldstone-auth-api-key`,
  and `keldstone-auth-sso`, plus `keldstone-sqlx::Page::total`, now lower to
  JavaScript-safe schema formats while preserving their Rust and JSON shapes.
- Generated CRUD resources from `keldstone generate resource --crud` use
  32-bit public path/response IDs and convert from SQLite row ids with explicit
  error handling.
- The `stack` starter now mounts the developer panel and prints its URL only in
  debug builds, matching the other starter templates.
- `keldstone new --help` and every documented subcommand `-h`/`--help` print
  usage and exit successfully; invalid options continue to fail with a nonzero
  exit status.
- Empty child route paths registered through a group (`Group::post("")`,
  `Group::get("")`, nested groups, and root groups) now resolve to the group prefix
  without a trailing slash.
- Removed the unused normal `tokio` dependency from `keldstone-mail` to avoid
  its packaging warning.
- Documented the JavaScript-safe integer contract rule for application DTOs and
  the `#[schemars(with = "u32")]` schema override for wide internal fields.

## 1.0.0 — 2026-12-29

This is the public Rust-first 1.0 release. Earlier entries below are retained
as pre-release development milestones.

### Added

- `keldstone-auth-sso`: per-organization enterprise OIDC SSO connections, email
  domain discovery, authorization-code + PKCE + state/nonce validation, JIT
  account provisioning and organization membership, encrypted client secrets,
  and memory/SQLx connection and pending-state stores.
- `keldstone-scim`: SCIM 2.0 Users and Groups endpoints over
  `AuthService`/`OrgService`, with per-organization hashed bearer tokens,
  memory/SQLx stores, configurable admin/member group mappings, audit hooks,
  and owner/last-owner protections.
- `keldstone-orgs`: organization rename, owner-only deletion with transactional
  cleanup and deletion guards for companion SSO/SCIM state, and atomic
  ownership transfer, with audit events, router routes, and SQLx implementations
  for SQLite/PostgreSQL/MySQL.
- Keldstone 1.0.0 release roadmap, release-order automation, SemVer baseline workflow,
  release-check script, SBOM/checksum artifacts, and opt-in tag release
  workflow.
- `keldstone-sqlx` idempotency feature with `SqlxIdempotencyStore`, fixed
  `keldstone_idempotency` table helpers, hashed keys, atomic claim/complete/abort
  semantics, expiry reclaim, and SQLite/PostgreSQL/MySQL support.
- `keldstone-sqlx` opt-in `telemetry` feature with safe-by-default
  `SqlxStatementLogging`, `configure_statement_logging`, and
  `SQLX_QUERY_LOG_TARGET` for SQLx statement/slow-statement logging; no query
  span injection or execution changes.
- `keldstone-auth-totp` versioned encryption key ring with key IDs,
  active/decrypt-only/retired states, rotation/rewrap helpers and opportunistic
  rewrap on successful verification/confirmation. Existing unversioned secrets
  remain readable through a legacy key; additive `key_id` schema migration
  helpers are included.
- `keldstone-audit` additive query, keyset pagination, age/count retention, and
  bounded JSONL/CSV export APIs with defaulted `AuditSink` methods, SQLx
  implementations, index setup helpers, and an `AuditAdminService`; custom 1.0
  sinks remain source-compatible via unsupported-operation defaults.
- `keldstone-webhooks` terminal-only delivery retention/purge, dead-letter
  redelivery with new delivery history, owner-scoped admin service helpers, and
  optional audit hooks. Custom 1.0 stores remain source-compatible via a
  defaulted retention method.
- `keldstone-webhooks` optional caller-keyed AES-256-GCM encryption at rest for
  signing secrets, with versioned key rings, legacy-plaintext migration mode,
  rewrap/activation/retirement helpers, and no breaking public field or
  constructor changes.
- `keldstone-jobs` additive opt-in wakeup hints: in-process memory notifications
  and PostgreSQL LISTEN/NOTIFY with reconnect/catch-up behavior; workers still
  claim and poll as the correctness fallback.
- `keldstone-sqlx` read-only migration startup drift guard (`verify_startup` /
  `ensure_migrations_up_to_date`) that fails closed on pending, dirty, missing,
  mismatched, or duplicate migrations without applying them.
- `keldstone-auth-session` passwordless email step-up: additive service methods
  and `/auth/step-up/magic-link` routes with session/user-bound, single-use
  tokens; password step-up remains the default built-in path.
- Core WebSocket route builders now accept opt-in `permessage-deflate` with
  shared message/frame limits for managed and codec typed sessions; existing
  managed defaults remain uncompressed and raw deflate APIs are unchanged.
- `keldstone-client-gen` additive Python target (`--language python`) emitting a
  standalone standard-library-only Python 3 client for the buffered JSON
  manifest v6/OpenAPI 3.1 subset; Rust remains the default target.
- `keldstone-panel` request timeline view and optional `metrics` feature with
  `Panel::with_metrics`, a read-only `/api/metrics` Prometheus-text endpoint,
  and a Metrics view; normal loopback/authorizer gating applies.
- Release automation now paces new crate names at crates.io's 10-minute limit,
  handles 429 retry timestamps, and splits Rust publication into resumable
  batches under GitHub Actions' job timeout.

- Published package naming: the project has been renamed from Rustify to
  Keldstone. The core package and library crate are `keldstone`, the derive
  package is `keldstone-derive`, and the CLI package is `keldstone-cli`
  (binary `keldstone`). The earlier `rustify-*` crate names published during
  staging are yanked/deprecated.
- Platform-layer foundations: SQLx migration status/verify/rollback reporting,
  generated starter DB admin binaries, `keldstone-seaorm`, ordered
  `keldstone-stack` lifecycle hooks, API keys/PATs with SQLx storage and scope
  guards, append-only audit events with auth integration, an optional outbound
  HTTP client, and typed transactional outbox events over `keldstone-jobs`.
- [ADR 0052](docs/adr/0052-platform-layer-foundations.md).
- MIT OR Apache-2.0 licensing, LICENSE files, workspace/package metadata,
  README inheritance, Rust 1.95 MSRV metadata, versioned internal path
  dependencies, and a [release checklist](docs/release.md).
- `--manifest-v3` export support in all starter exporters and
  `keldstone client --manifest-v3`.
- Streaming `BodyLimit` byte budgets on `RequestBody`; `RequestBodyError`
  implements `IntoResponse` for 413/408/400 Problem Details.
- Route-level `.produces(...)` and `.consumes(...)` constraints for typed and
  raw routes, 406/415 responses, route-scoped `Accepted` insertion, and
  `Vary: Accept`.
- `TlsConfig::from_pem_with_client_ca`, `from_pem_files_with_client_ca`, and
  `from_reloader_with_client_ca` mTLS convenience constructors.
- `OpenApiDocs::script_integrity`, `style_integrity`, and `nonce` attributes.
- `CertificateReloader::set_default_ocsp`, `clear_default_ocsp`, and
  `reload_default_pem_with_ocsp` for caller-supplied DER OCSP responses.
- `SqlxSessionStore::purge_expired` and optional `postgres`/`mysql` SQLx driver
  features with env-gated integration tests.
- `AcmeConfig::root_certificate_file`, an env-gated Pebble integration test, and
  combined HTTP/2 WebSocket permessage-deflate coverage.
- [ADR 0034](docs/adr/0034-release-followup-hardening.md).

### Changed

- `keldstone-cli` now ships its full project templates in the published crate;
  template manifests use `.tmpl` assets so Cargo does not treat them as nested
  packages that would be omitted from the tarball.
- Database stack upgraded to SQLx 0.9.1 and `keldstone-seaorm` to SeaORM 2.0.4
  (both require Rust 1.94, within the 1.95 MSRV). Bundled SQLite now uses
  `libsqlite3-sys` 0.40.0 (SQLite 3.54.1), clearing RUSTSEC-2026-0459 and
  removing its `deny.toml` exception. Placeholder-rewritten dynamic SQL is
  wrapped with SQLx's `AssertSqlSafe`, the migration status/verify/rollback
  helpers use the default `_sqlx_migrations` table, and the `mysql` features
  enable SQLx's `mysql-rsa` for non-TLS password authentication.
- `keldstone-seaorm` now targets SeaORM 2.0 because SeaORM 1.x still requires
  SQLx 0.8. Applications that expose or construct SeaORM 1.x types must upgrade
  to SeaORM 2.0 when adopting Keldstone 1.0.0.

- Public metadata now sets the repository, docs.rs documentation links,
  shared keywords/categories, and crate-local READMEs for all publishable
  crates. The Node adapter is versioned for release as `0.3.0-experimental.0`
  on the experimental npm channel; Node-native application/contract parity is
  implemented while dedicated-host performance certification and 1.0 promotion
  are deferred with no performance claim.
- Release hardening adds `deny.toml`/CI supply-chain checks and an MSRV CI job;
  upgrades OpenDAL in `keldstone-storage` to 0.60 to clear inherited quick-xml
  advisories; and documents the accepted upstream advisory exceptions in
  `docs/security.md`.
- Request-limit documentation, the streaming upload example, TCP/TLS docs, and
  the limitations list now reflect the new convenience surfaces.
- Review hardening: `keldstone-http-client` now prepends the Bearer scheme,
  reports invalid headers separately, honors `Retry-After`, and uses jittered
  exponential backoff; webhook timestamp mode signs `{timestamp}.{body}` with a
  bounded replay cache; OTLP trace/log exporters use batch processors with the
  isolated blocking reqwest client (exports do not block Tokio worker threads);
  login performs dummy Argon2id verification for unknown accounts;
  API-key `last_used_at` writes are throttled; signed storage tokens use a
  base64url v2 format and enforce expiry; CI covers `main` and `master` and
  checks the README workspace table.
- Wave-one foundations: W3C trace extraction/injection across core, outbound
  HTTP, jobs, notify, and telemetry; generic `Input` derive with crate override;
  cursor pagination and serializable pages; tenancy resolvers and Postgres RLS
  transaction helper; `keldstone-clock` with API-key/webhook integration; and
  `AppRuntime` ordered shutdown with explicit telemetry flush.
- Wave-one follow-ups/Wave-two start: auth-session and rate-limit clock
  injection; jobs generic/in-memory/SQLite/SQLx/Redis clock injection; trybuild
  compile-pass/fail derive coverage; opt-in SSRF URL policy
  and per-origin circuit breaker in `keldstone-http-client`.
- Wave-two auth/webhooks: `keldstone-auth-totp` (TOTP, encrypted secrets, replay
  prevention, recovery codes); account lockout with SQLx storage and opt-in
  step-up auth; `keldstone-webhooks` for reliable signed customer deliveries with
  job retries, rotation, dead-lettering, auto-disable, and SSRF policy; notify
  webhooks now use the shared HTTP client transport. Optional SQLx stores are
  available for TOTP enrollments and webhook endpoints/secrets/deliveries.
- Wave-three ecosystem/services: buffered `keldstone-tower` bridge;
  runtime-reloadable flags with allow/deny and percentage rollouts;
  `keldstone-cache` TTL/tag invalidation/SWR/singleflight with optional Redis;
  `keldstone-lease` fenced leases on memory, PostgreSQL, and Redis;
  `keldstone-i18n` locale negotiation/catalogs plus auth email, templates, and
  Problem Details hooks.
- Wave-four operations adapters: Unix-domain and systemd-activated listeners;
  production in-process invocation; `keldstone-lambda` API Gateway v1/v2 adapter;
  `keldstone-orgs` organizations/memberships/invitations with memory/SQLx stores
  and tenant/role context; typed binary WebSocket codec routes with MessagePack;
  and the Rust-native `keldstone-client-gen` manifest/OpenAPI client generator.

### Not changed

- Automatic selection among multiple response representations, generated-client
  support for XML/YAML/MessagePack, automatic ACME renewal/account storage,
  OCSP/file watching, external HTTP/3 conformance, and dedicated-host
  performance evidence remain explicitly out of scope.

## Pre-1.0 — framework gap closure

### Added

- App-wide `App::fallback` and `App::method_not_allowed` raw handlers with an
  `AllowedMethods` extension and framework-preserved `Allow` headers.
- `App::with_status_handler` and `StatusContext` for replacing final responses
  by status before response shaping and observability; panic-safe and
  non-recursive, covering handler panics and timeouts.
- Typed multipart file fields through `#[input(file)]` for `Upload`,
  `Option<Upload>`, `Vec<Upload>`, and `Option<Vec<Upload>>`, with bounded
  spooling, duplicate/missing handling, clone-safe temporary-file cleanup, and
  `App::with_multipart_limits`.
- HTTP/2 WebSockets over RFC 8441 extended CONNECT through the
  `websocket-http2` feature, including `App::connect`/`Group::connect`, the h2
  stream tunnel adapter, 200 handshake responses, subprotocols, and existing
  WebSocket/deflate handlers.
- Static-file completion: multipart byte ranges, `If-Range`, coalesced
  unsatisfiable ranges, range-count bounds, and opt-in escaped
  `StaticFiles::directory_listing` with trailing-slash redirects and root
  confinement.
- Optional `request-limits` middleware: `ConcurrencyLimit` (503 load shedding
  with optional queue timeout), `Timeout` (504 request timeout with
  cancellation), and `BodyLimit` (declared and buffered body checks), usable at
  app/group level and, for concurrency/timeout, as typed route layers.
- Optional `keldstone-sqlx` `sessions` feature with a fixed `keldstone_sessions`
  table, transactional delete+insert saves, SQLite/PostgreSQL/MySQL placeholder
  handling, expired-row filtering, and exported `CREATE_SESSIONS_TABLE_SQL`.
- `CertificateReloader` with exact/wildcard/default SNI resolution, atomic
  certificate reload from PEM bytes or files, failed-reload preservation, and
  `TlsConfig::from_reloader` for new HTTP/1.1, HTTP/2, and HTTP/3 connections.
- Optional experimental `keldstone-acme` crate for HTTP-01 certificate
  provisioning through `instant-acme`: account/order handling, shared challenge
  handler, `CertificateReloader` installation, explicit terms/contact config,
  and redacted certificate debug output.
- OpenAPI docs UI presets: Scalar, ReDoc, and Swagger UI constructors with
  configurable asset URLs, `OpenApiUi`, escaped URL embedding, and CSP guidance;
  the existing self-contained viewer remains the default.
- Optional `xml`, `yaml`, and `messagepack` body formats with `#[input(body,
  format = "...")]`, `Xml<T>`/`Yaml<T>`/`MessagePack<T>` response wrappers,
  media-type-aware OpenAPI responses, hardened parser limits, and manifest
  export rejection for formats generated clients cannot consume.
- Optional session-backed `flash` middleware and `FlashMessages` extension:
  one-shot incoming/outgoing strings, bounded counts and byte lengths, reserved
  `__keldstone_flash` session key, and clear ordering requirements with
  `Sessions`.
- Manifest v3 with a `file` schema kind and per-route `files` metadata; v1/v2
  export rejects file-bearing routes. OpenAPI merges file fields as binary
  request properties, and TypeScript v3 clients accept `Blob` values and
  serialize multipart `FormData`.
- Optional `private-cookies` feature using `cookie`'s authenticated encryption:
  separate encryption keys, `CookieJar::add_private`/`get_private`, and
  previous-key rotation that reissues verified cookies under the current key.
- Optional `negotiation` feature with `Accept`/`MediaType`/`Accepted`,
  q-value and wildcard preference selection, `App::with_content_negotiation`,
  `Vary: Accept` helpers, and a 406 Problem Details helper.

# Changelog

## Pre-1.0 — batteries completion and auth hardening

### Added

- Negotiated gzip, deflate, Brotli (`compression-brotli`), and Zstandard
  (`compression-zstd`) response compression; bounded request decompression
  (`request-decompression`) with semantic header replacement.
- Typed URL-encoded and multipart text-field bodies via
  `#[input(body, format = "urlencoded" | "multipart")]`, manifest v2 body
  formats, OpenAPI request media types, and generated client form serialization.
- `response-cache`: bounded response caching, weak ETag generation, and
  conditional GET/HEAD responses with Vary and authenticated/cookie bypass
  rules.
- `idempotency`: `Idempotency-Key` claim/replay semantics with bounded memory
  and Redis stores.
- `authorization`: verified `Principal`, asynchronous `Authorizer`, and
  authentication/role/scope guards. Companion crates `keldstone-auth-jwt`
  (JSON Web Key Set verification), `keldstone-auth-password` (Argon2id), and
  `keldstone-authz-casbin`.
- Trusted-proxy CIDR networks and RFC 7239 `Forwarded`; session sliding TTLs
  and previous-key rotation; SSE `SseEventLog` replay; sliding-window and
  token-bucket rate limits in memory.
- Explicit OpenAPI security-scheme definitions and per-route requirement
  alternatives.
- Safe-method opt-in HTTP/3 0-RTT and a passive `AltSvc` response middleware.
- Opt-in WebSocket `permessage-deflate` via `websocket-deflate`,
  `accept_deflate_with_options`, and `DeflateWebSocket`, with `ws-pmd`
  negotiation/codecs and bounded decompressed message sizes.
- HTTP request/response trailers across HTTP/1.1 chunked, HTTP/2, and HTTP/3:
  buffered `Request::trailers`, `RawRequest::trailers`, and
  `Response::with_trailer`/`with_trailers` with bounded parser storage and
  unsafe trailer-field filtering. Streaming request trailers are not exposed.
- Optional `keldstone-auth-jwt` `oidc` feature with OpenID Connect discovery,
  ID-token validation, nonce verification, safe algorithm filtering, and
  integration with `JwtAuthentication` through the new `TokenVerifier` trait.
- Redis stores for idempotency and response caching in `keldstone-redis`; its
  test suite is now exercised by the CI Redis job.
- [ADR 0021](docs/adr/0021-batteries-completion-and-auth-hardening.md).

### Limitations

- HTTP/3 still excludes WebTransport, extended CONNECT, and server push;
  buffered trailers are supported but streaming request trailers are not
  exposed. 0-RTT only dispatches safe methods and `Alt-Svc` is
  configured without discovery. Interactive OAuth/OIDC login and
  authorization-server behavior remain out of scope; ID-token validation is
  available separately through the optional `oidc` feature.
- Redis rate limiting now implements fixed-window, sliding-window-counter,
  and token-bucket algorithms.

## Pre-1.0 — HTTP/3 over QUIC

### Added

- Opt-in `http3` feature in `keldstone-http` and `keldstone` (included in
  `batteries`) backed by `h3`, `h3-quinn`, and `quinn`.
- `Http3Config` (100 concurrent bidirectional streams per connection, 256
  in-flight requests per listener by default; validated builders) and
  `TransportConfig::http3`, which requires TLS and binds a QUIC/UDP endpoint
  on the TCP listener's port with ALPN `h3` and TLS 1.3.
- Server-side HTTP/3 request/response dispatch through the existing route,
  middleware, contract, and streaming-body surfaces, with HTTP/3 version and
  HTTPS scheme mapping, header/body limits, body streaming when enabled,
  buffered fallback, streaming responses, and graceful GOAWAY shutdown.
- Framework integration tests using a real `h3`/Quinn client for typed/raw
  routes, scheme/version mapping, buffered and streamed request bodies,
  streaming responses, body-limit rejection, TCP TLS fallback, and graceful
  shutdown with an in-flight request.
- [ADR 0020](docs/adr/0020-http3-over-quic.md).

### Changed

- `batteries` includes HTTP/3; the default build and HTTP/1.1 path remain
  unchanged.
- CI adds HTTP/3 clippy and integration-test coverage. No HTTP/3 conformance
  suite or dedicated-host performance claim is included.

### Limitations

- No WebTransport, extended CONNECT, or server push. HTTP/3 request/response
  trailers, safe-method 0-RTT, and the passive `AltSvc` middleware are added
  in the later batteries-completion section. `Expect` requests receive 417.
  The Node adapter and generated TypeScript client do not gain an HTTP/3
  transport.

## Pre-1.0 — post-M6 Wave 5 follow-up

### Added

- CI starter/CLI smoke checks covering the `api`, `web`, and `full` templates,
  plus a `websocket_handshake` fuzz target and error-path tests for malformed
  multipart bodies, template failures, safe SQLx errors, and WebSocket version
  rejection.
- Manifest v2 consumption in `keldstone-client`/`keldstone-client-gen`:
  generated header/cookie inputs, constraint checks with
  `ClientValidationError`, v2 route documentation, and v1 backward
  compatibility; starter exporters now emit v2 by default.
- OpenAPI security schemes and operation requirements inferred from canonical
  `BearerToken`/`BasicCredentials`/`ApiKey` inputs, plus group tag inheritance.
- `keldstone new --template full` starter with SQLx SQLite, Askama rendering, a
  migration, and a typed users API.
- Opt-in `keldstone-redis` crate with `RedisSessionStore`,
  `RedisRateLimitStore`, and a pluggable `RateLimitStore` API.
- `keldstone.request` tracing spans with request-id/status/latency correlation;
  OpenTelemetry tracing can be bridged through a subscriber such as
  `tracing-opentelemetry`.
- Managed WebSocket sessions (`WebSocketOptions`, `ManagedWebSocket`) with
  subprotocol selection, idle timeouts, and heartbeats; multipart named
  accessors and `Upload::open` async readers.
- [ADR 0019](docs/adr/0019-wave5-follow-up-hardening.md).

### Changed

- `RateLimit::with_store` accepts async stores; store errors fail open while
  the default bounded in-memory limiter keeps its existing behavior.
- Starters export manifest v2; generated clients remain compatible with v1.
- `keldstone routes`/`openapi`/`client`, docs, and deployment guidance reflect
  the new integrations and retained limitations (HTTP/2 extended CONNECT,
  custom OpenAPI auth metadata, and single Redis connection-manager scope).

### Verification

- `scripts/test-starters.sh` compiles all starter templates against local
  framework crates and exercises routes/OpenAPI/client export.
- TypeScript tests cover v1/v2 generation, v2 header/cookie/constraint runtime
  behavior, and v1/v2 Rust-to-client E2E calls.
- Wave 3/4 tests cover OpenAPI security/group metadata, managed
  WebSocket options, malformed multipart, and error paths.
- Redis integration tests run against a real Redis service in the CI Redis job
  (`KELDSTONE_REDIS_URL`); local runs skip them when the variable is unset.

## Pre-1.0 — post-M6 Wave 5

### Added

- Opt-in `batteries` meta-feature enabling static files, cookies, sessions,
  CSRF, auth, security, rate limiting, SSE, OpenAPI, metrics, health,
  OpenTelemetry, multipart, WebSocket, TLS, HTTP/2, validation, and testing.
- `keldstone-cli` with the `keldstone` binary:
  - `new` with `api` and `web` starter templates, Dockerfiles, and export
    binaries;
  - `dev` wrapper for `cargo run`;
  - `routes` for manifest v1/v2 or OpenAPI route tables;
  - `openapi` validation/format/export;
  - `client` delegation to `keldstone-client-gen` with environment, local, and
    PATH resolution.
- Official `keldstone-sqlx` crate with `Database<DB>`, pool/transaction/ping
  helpers, safe `DbError` Problem Details mapping, and a SQLite example.
- Official `keldstone-templates` crate with optional `askama` and `minijinja`
  response helpers under the `keldstone-templates` package.
- [CLI guide](docs/cli.md), [integration guide](docs/integrations.md),
  [cookbook](docs/cookbook.md), [deployment guide](docs/deployment.md), and
  [ADR 0018](docs/adr/0018-wave5-batteries-cli-and-integrations.md).

### Changed

- `keldstone` remains lean by default; `batteries` and the integration crates
  are opt-in.
- Starter projects use `batteries` and include `schemars` for `JsonSchema`
  derives.
- Node/TypeScript packages and the manifest-v1 generated-client pipeline are
  unchanged; no performance-parity claim is published.

### Verification

- CLI unit tests cover starter generation, route parsing, and OpenAPI
  validation; generated API/web starters compile against the local framework
  and the route/openapi/client workflow was exercised end to end.
- SQLx tests use an in-memory SQLite pool with the optional `sqlite` feature;
  template tests cover both Askama and MiniJinja wrappers.

## Pre-1.0 — post-M6 Wave 4

### Added

- Opt-in streaming request bodies:
  - `ServerConfig::with_streaming_request_bodies()` and
    `ServerConfig::stream_request_bodies`;
  - `RequestBody`/`RequestBodyError`, `Request::body_stream()`, bounded
    eight-chunk backpressure, HTTP/1.1 Content-Length/chunked pumping, HTTP/2
    flow-controlled pumping, and automatic buffering for non-streaming
    framework routes;
  - `.stream_request_body()` raw-route opt-in and streamed bodies on
    `RawRequest`.
- Optional `multipart` feature:
  - `MultipartForm::from_request`, `MultipartLimits`, `MultipartField`,
    `Upload`, and `UploadData`;
  - total/per-part/field/part-count limits, memory thresholds, temporary-file
    spooling and cleanup, streamed or buffered body support, and
    `IntoResponse` error mapping.
- `CompressionConfig::streaming(true)` for incremental gzip compression of
  streaming responses, including trailer emission, Vary handling, and removal
  of Content-Length metadata.
- Optional `websocket` feature:
  - HTTP/1.1 and TLS WebSocket handshake validation, `accept` /
    `accept_with_config`, 101 switching-protocol response writing, bounded
    duplex bridging, Tungstenite frame handling, and default WebSocket limits;
  - `WebSocket`, `Message`, `WebSocketConfig`, and `WebSocketError` exports.
- Cooperative cancellation:
  - `App::with_cancellation()` opt-in, `CancellationToken` request-extension
    token, and `cancelled()` future;
  - cancellation on handler timeout/panic and when a streaming response body
    is dropped, plus request-timeout/stream-cancellation tests.
- `Upgrade`/`UpgradedStream` engine seam for switching protocols.
- Upload and WebSocket examples, Wave 4 tests, and
  [ADR 0017](docs/adr/0017-wave4-streaming-uploads-and-websockets.md).

### Changed

- The default request path remains buffered and unchanged; streaming bodies,
  streaming compression, and streaming routes are explicit opt-ins.
- `ServerConfig` has a new `stream_request_bodies` field (default `false`).
- HTTP/1.1 permits 101 only when an upgrade handler is attached, and forwards
  the application's `Connection`/`Upgrade` headers for that response.
- Node/TypeScript packages are unchanged; no performance-parity claim is
  published.

### Verification

- Wave 4 tests cover H1 partial/chunked streaming bodies, H2 streaming bodies,
  buffered fallback in streaming server mode, multipart spooling and limits,
  gzip streaming compression, WebSocket round-trips over H1 and TLS, and
  cooperative timeout/stream cancellation.
- Existing H1 allocation, H1/H2 conformance, and host gates remain mandatory.

## Pre-1.0 — post-M6 Wave 3

### Added

- Optional `openapi` feature:
  - `App::openapi()`/`openapi_with(OpenApiInfo)`/`openapi_json()` export an
    OpenAPI 3.1 document from schema-bearing route contracts;
  - path/query/header/cookie parameters, constraints, request bodies, success
    responses, 400/default Problem Details, summaries/tags, and hoisted
    `$defs` rewritten into `components.schemas`;
  - `OpenApi` and `OpenApiDocs` `RawHandler` implementations for serving the
    JSON document and a self-contained docs viewer.
- Additive contract manifest v2 (`MANIFEST_VERSION_V2`,
  `App::contract_manifest_v2()`/`contract_manifest_v2_json()`) with per-field
  constraints and header/cookie fields. Manifest v1 and current generated
  TypeScript/Node clients remain unchanged.
- Route metadata builders `.summary()`, `.description()`, `.tag()`, and
  `.tags()`, plus matching `RouteMetadata` accessors.
- Optional `metrics` feature:
  - route-template-keyed request counters and latency histograms;
  - Prometheus text export through `Metrics::render_prometheus()` and
    `Metrics` as a `RawHandler`;
  - explicit low-cardinality labels for unmatched/automatic routes;
  - `App::with_metrics(Metrics)` opt-in recording.
- Optional `health` feature with `Health` readiness checks, `Liveness`
  handlers, `App::serve_liveness`, `App::serve_readiness`, JSON status bodies,
  503 readiness failures, and `Cache-Control: no-store`.
- Optional `otel` feature (implying `metrics`) registering OpenTelemetry
  request count and duration instruments with route-template attributes.
- [ADR 0016](docs/adr/0016-wave3-openapi-metrics-and-docs.md) and an OpenAPI
  example.

### Changed

- Core input metadata now exposes compile-time constraints for path, query,
  header, and cookie fields to manifest/OpenAPI exporters.
- The default Rust request path and dependency graph remain unchanged; all
  Wave 3 features are opt-in. Node/TypeScript packages are unchanged.

### Verification

- Wave 3 tests cover manifest v2 constraints/header/cookie metadata, OpenAPI
  parameter/constraint/schema generation, component reference rewriting, docs
  handlers, route-template metrics, and health check state.
- Existing Wave 1/2 tests and H1/H2 conformance checks continue to pass; no
  new performance-parity claim is published.

## Pre-1.0 — post-M6 Wave 2

### Added

- Optional `static-files` feature: streaming GET/HEAD static service, strong
  ETags, Last-Modified, conditionals (`If-None-Match`, `If-Modified-Since`),
  single byte ranges, precompressed `.br`/`.gz` variants, index files, SPA
  fallback, MIME/cache headers, canonical-root/traversal/symlink protection,
  and `App::serve_static`/`Group::serve_static` routing.
- `Response::with_content_length` for sized streaming responses, with
  fixed-length framing on HTTP/1.1 and content-length metadata on HTTP/2.
- Optional `cookies` feature with `CookieManager`/`CookieJar` middleware,
  request-scoped get/add/remove, and signed cookies through `cookie::Key`.
- Optional `sessions` feature with signed session ids, a bounded
  `MemorySessionStore`, pluggable async `SessionStore`, typed JSON session
  values, TTL, lazy persistence, and configurable cookie security attributes.
- Optional `csrf` feature with session-backed tokens, constant-time header
  comparison, `CsrfToken` extension, and 403 Problem Details on failure.
- Optional `auth` feature with `BearerToken`, `BasicCredentials`, and `ApiKey`
  input extractors with redacted Debug output.
- Optional `security` feature with default security headers, HTTPS/forwarded
  HSTS, trusted-proxy `X-Forwarded-For`/`X-Forwarded-Proto` handling, and
  `ClientIp`/`ForwardedScheme` extensions.
- Optional `rate-limit` feature with bounded fixed-window in-memory limiting,
  trusted client-IP/header keys, standard rate-limit headers, and 429
  Problem Details with `Retry-After`.
- Optional `sse` feature with formatted `SseEvent` streams, response headers,
  and terminable comment keep-alives.
- [ADR 0015](docs/adr/0015-wave2-production-web-essentials.md), a static-site
  example, and Wave 2 integration/feature tests.

### Changed

- `keldstone-http` now honors `Response::with_content_length` for streaming
  bodies; full/empty bodies still derive their length from the body.
- The H1/H2 sized-stream paths preserve the existing static-GET allocation
  gate; all Wave 2 features are opt-in and absent from the default build's
  request path.
- Node/TypeScript packages are unchanged; no performance-parity claim is
  published for Wave 2.

### Verification

- Wave 2 tests cover static files (conditionals, ranges, precompression, SPA,
  traversal, symlinks, root/group mounts), cookies and signed cookies,
  sessions/CSRF, auth extractors, trusted proxies/security headers, rate
  limiting, and SSE including keep-alives.
- HTTP/1.1 and HTTP/2 tests cover known-length streaming responses.
- Each Wave 2 feature compiles and lints independently; the combined feature
  set passes all Wave 2 tests.

## Pre-1.0 — post-M6 Wave 1

### Added

- Route groups and nested prefixes with `Group::layer` route-agnostic
  middleware, plus `App::layer` application-wide middleware. Group prefixes are
  flattened at registration; group middleware runs before input extraction and
  applies only to routes registered after the layer call and to implicit HEAD.
- Optional route names and route metadata via `RouteBuilder::name`,
  `App::route_metadata()`, and `RequestContext::route()` for group middleware.
- Typed header and cookie fields on `Input` (`header = "..."`, `cookie = "..."`),
  wire-name overrides (`rename = "..."`), case-insensitive header matching,
  cookie parsing through the `cookie` crate, and header/cookie schema metadata.
- New scalar constraints: `in = [...]`, plus `pattern = "..."` and supported
  `format` values under the optional `validation` feature. Nested body
  validation uses `#[input(body, validate)]` with `garde`. Header/cookie fields
  and new constraints are not yet encoded in manifest version 1.
- Response wrappers `Text`, `Html`, `Bytes`, and `Redirect`, and
  `App::with_error_hook` for 4xx/5xx reporting after response shaping.
- Optional `testing` feature with in-process `TestClient`/`TestResponse` and
  real-listener `TestServer`, backed by a safe `keldstone-http` request builder.
- `keldstone::prelude` and [ADR 0014](docs/adr/0014-wave1-routing-middleware-and-inputs.md).

### Changed

- The handler timeout and panic boundary now also cover application/group
  middleware, not only the endpoint call. Response streaming remains outside
  that boundary.
- Header/cookie input parsing scans borrowed request values without building a
  header map. Header/cookie scalar targets still allocate according to their
  target type.
- Node/TypeScript packages are unchanged by this wave.

### Verification

- New integration tests cover route groups and nested prefixes, app/group
  middleware ordering, CORS preflight, automatic OPTIONS/405/404 behavior,
  typed headers/cookies, renames, allow-lists, pattern/format validation,
  nested `garde` body validation, response wrappers, error hooks, and
  TestClient/TestServer.
- The flat and grouped typed static-GET allocation gates both remain at one
  erased endpoint future allocation per request.
- `validation` and `testing` are optional features; default builds retain the
  existing dependency and allocation profile.

## Pre-1.0 — Node adapter TLS and HTTP/2

### Added

- `keldstone-node` 0.2.0 adds `https` and `http2` server options: HTTPS
  HTTP/1.1, secure HTTP/2 with HTTP/1.1 ALPN fallback, and prior-knowledge
  h2c behind the existing route, validation, response-helper, deadline, and
  cancellation API.
- Node transport tests cover HTTPS HTTP/1.1, secure HTTP/2, h2c, request bodies
  without `content-length`, pseudo-header filtering, response-header
  filtering, and option validation.
- Node HTTPS and secure HTTP/2 benchmark baselines plus pre-registered gates
  in [the TLS/HTTP2 protocol](benchmarks/tls-http2-performance-protocol.md).

### Changed

- The Node adapter uses Node's built-in HTTPS/HTTP2 servers and OpenSSL stack;
  the rejected N-API bridge remains an experimental benchmark artifact.
- `keldstone-node` is now 0.2.0. The generated TypeScript client is unchanged.

### Verification

- `pnpm --filter keldstone-node test` passes the HTTP, HTTPS, secure HTTP/2, and
  h2c adapter tests, including the type consumer check.
- The new transport benchmark baselines and runner are smoke-tested; no
  dedicated-host performance result or parity claim has been recorded.

## Pre-1.0 — M6 native TLS and HTTP/2

### Added

- Optional `tls` feature with `TlsConfig`, `TransportConfig`,
  `App::bind_transport`, `Server::bind_transport`, and
  `keldstone_http::serve_transport`. TLS uses rustls, TLS 1.2/1.3, ALPN, and a
  configurable 10-second handshake default.
- Optional `http2` feature with `Http2Config`, HTTP/2 over TLS with ALPN
  `h2`/`http/1.1` fallback, and prior-knowledge h2c. Defaults are 32
  concurrent streams per connection and 256 in-flight requests per listener;
  both are configurable with validated builders.
- HTTP/2 request/response mapping over the existing semantic `Service` seam,
  including buffered bodies, streaming responses with send-window
  backpressure, trailers drained and discarded, `100-continue`, CONNECT
  rejection, stream-local errors, idle close, and GOAWAY graceful shutdown.
- ADR 0011, ADR 0012, the HTTP/2 requirements matrix, and pinned h2spec 2.6.0
  CI coverage (`scripts/h2spec.sh`).
- A `http2_semantics` fuzz target covering Keldstone-owned request conversion,
  header validation, and response-header sanitization, beyond upstream
  h2/rustls fuzzing.
- Runnable TLS/HTTP2 and prior-knowledge h2c framework examples under
  `crates/keldstone/examples/`, plus a consolidated limitations page.
- M6.4 TLS/HTTP2 benchmark baselines (`hyper-http2-baseline`,
  `keldstone-http2-engine-baseline`, `keldstone-http2-framework-baseline`), the
  `run-tls-http2-baselines.sh` runner, and the pre-registered
  [TLS/HTTP2 performance protocol](benchmarks/tls-http2-performance-protocol.md).

### Changed

- HTTP/1.1 connection exits now perform a write-timeout-bounded transport
  shutdown, so TLS peers receive `close_notify` on normal, half-close, timeout,
  and error paths. Existing H1 TCP behavior and allocation budgets are
  unchanged.
- CI runs the full default/`tls`/`http2`/`tls,http2`/all-features matrix,
  all-features rustdoc, fuzz-feature and fuzz-target compilation, and the
  pinned strict h2spec job.
- For M6.0–M6.3, the Node adapter and generated TypeScript client were
  unchanged; the TLS/HTTP2 follow-up is recorded in its own changelog section
  above and the generated client remains unchanged.

### Verification

- `cargo test --workspace` and `cargo test --workspace --all-features` pass,
  including TLS and HTTP/2 engine/framework tests.
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`,
  formatting, rustdoc, fuzz-target compilation, and the HTTP/1.1 requirements
  matrix remain clean.
- A short local `http2_semantics` fuzz campaign completed without a crash
  artifact.
- h2spec 2.6.0 strict mode reports 147 tests, 146 passed, 1 skipped (disabled
  server push), 0 failed.
- TLS/HTTP2 benchmark tooling and the runner were smoke-tested; no
  dedicated-host gate result is recorded, and no TLS/HTTP2 performance claim
  is made.

### Known limitations

- The Node adapter TLS/HTTP2 support is a separate follow-up recorded above;
  the generated TypeScript client remains unchanged.
- Server push, CONNECT/extended CONNECT, HTTP/3, request-body streaming, and
  application-visible trailers remain outside the M6 HTTP/2 surface.
- A per-stream header-read timeout has no direct h2 equivalent; the accepted
  gap and its compensating header/stream/connection/idle limits are recorded
  in ADR 0012 and the HTTP/2 requirements matrix.
- No TLS/HTTP2 performance parity claim is made.
- The consolidated limitation list is in [docs/limitations.md](docs/limitations.md).

## Pre-1.0 — M5 Node adapter

### Added

- `keldstone-node` 0.1.0: TypeScript-only server API with `createServer`, route
  helpers, Standard Schema validation for params/query/body, typed contexts,
  response helpers, `HttpError`, Problem Details output, request deadlines,
  bounded in-flight handling, and client-disconnect signal cancellation.
- A TypeScript router that mirrors Keldstone's static-priority, parameter,
  catch-all, backtracking, automatic HEAD, and automatic OPTIONS rules.
- Node-native adapter tests covering routing, validation, response/error
  shapes, timeouts, saturation, and disconnect cancellation. CI runs them on
  Node 22 and 24.
- Benchmark harness support for selecting reference workloads with
  `WORKLOADS`, optional per-process CPU/memory ceilings via systemd cgroups,
  per-workload warmups, paired-trial summaries, per-server CPU/RSS sampling,
  and an isolated build helper for the experimental N-API bridge.
- A typed-framework benchmark baseline (`keldstone-baseline`) plus
  benchmark-only engine attribution controls for timeout and connection-cap
  experiments.
- A pre-registered dedicated-host performance protocol and Phase 0 readiness
  record; the current shared host remains diagnostic-only.

### Changed

- The N-API bridge missed the Fastify reference JSON gate after the bridge
  spike and the one bounded redesign. The shipped adapter now uses the
  Node-native HTTP fallback accepted in ADR 0010, behind the same TypeScript
  API. The package no longer loads a native addon and has no prebuilt platform
  binary requirement.
- Requests and responses remain buffered; request bodies are limited to
  16 MiB. HTTP parsing, header limits, and connection behavior are Node's
  rather than the in-house Rust engine's. The Rust framework is unchanged.

### Verification

- `pnpm --filter keldstone-node test` passes all adapter tests and the type
  consumer check.
- The final five-trial pinned reference JSON gate recorded 82,607 req/s and
  1.509 ms p99 for the adapter against Fastify's 69,950 req/s and 1.749 ms
  p99. A subsequent seven-trial resource-capped recheck found parity:
  71,832 vs 70,149 req/s, paired median ratio 100.3% (range 84.6%-112.0%).
  The shared development host produced large run-to-run variance; the
  [M5 gate report](benchmarks/results/2026-12-25-m5-node-adapter-gate.md)
  and [resource-capped recheck](benchmarks/results/2026-12-26-m5-node-adapter-resource-capped.md)
  record the bridge misses, fallback iterations, and that limitation.

### Known limitations

- The adapter is buffered and single-process; streaming, TLS, and HTTP/2 are
  not part of M5.
- The experimental `crates/keldstone-node` bridge is not a supported shipping
  surface.

## Pre-1.0 milestone — 2026-12-25

Rust v1 hardening milestone. The Rust crates and `keldstone-client` are version
1.0.0; the Node adapter remains a later milestone.

### Added

- Typed Rust route contracts, compile-time input decoding, scalar
  `min`/`max`/`min_len`/`max_len` constraints, guards, route layers, shared
  state, typed extensions, raw routes, and raw request snapshots.
- Contract manifest version 1 and the generated `keldstone-client` TypeScript
  client with exact success-status handling and typed `KeldstoneError` errors.
- Opt-in application built-ins: request ids, CORS preflights and response
  headers, gzip for complete buffered responses, and request tracing events.
- H1 HTTP/1.1 engine with strict framing, Host validation, limits, timeouts,
  graceful shutdown, streaming responses, and allocation/conformance gates.
- Coverage-guided fuzz targets for request heads, chunked bodies, query
  decoding, and route patterns.

### Verification

- Rust workspace tests, clippy (`-D warnings`), rustfmt, and rustdoc checks
  pass; the typed static-GET allocation gate remains one allocation per
  request.
- TypeScript client tests and the Rust-server-to-generated-client end-to-end
  test pass.
- Short coverage-guided fuzz campaigns completed without a crash artifact.
- The M4 Rust v1 gate report records the available performance evidence. The
  dedicated-host throughput/p99 parity gate is not certified; the in-house
  engine was retained because the pinned CPU-cost probes did not establish a
  reliable miss, and no fallback was invoked.

### Known limitations

- Peer-FIN cancellation remains deferred; handler timeout is the v1
  cancellation mechanism (ADR 0006).
- Performance parity with hyper is not claimed until the dedicated-host gate
  is rerun.
- No route groups or user-defined application-wide middleware; no header
  extractors, request-body streaming, or wire-name renaming.
- Generated clients cover schema-bearing non-HEAD/OPTIONS routes and do not
  enforce server-side scalar constraints or validate response bodies at
  runtime.
- The Node adapter (M5) is not part of this release.
