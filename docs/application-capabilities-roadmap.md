# Keldstone application capability roadmap

- Status: Waves A–E complete for the approved Rust-first scope
- Scope: Rust-first optional companion capabilities; the Node adapter parity
  program remains a separate track
- Plan: [ADR 0037](adr/0037-application-jobs-mail-and-notifications.md)

This roadmap tracks post-1.0 application capabilities that are intentionally
outside the core HTTP framework and outside the Node adapter parity program.
MCP/agent gateway work is deferred and is not part of this roadmap.

## Wave status

| Wave | Capability | Status | Primary crate(s) |
| --- | --- | --- | --- |
| A | Background jobs, scheduler, mail, notifications | Complete | `keldstone-jobs`, `keldstone-mail`, `keldstone-notify` |
| B | Interactive auth: sessions, email flows, OAuth/OIDC, passkeys | Complete | `keldstone-auth-session`, `keldstone-auth-oauth`, `keldstone-auth-passkey`, `keldstone-auth-sqlx` |
| C | Cross-node pub/sub and presence | Complete | `keldstone-pubsub` |
| D | Object storage and direct uploads | Complete | `keldstone-storage` |
| E | Typed config, diagnostics, docs, streaming clients | Complete | `keldstone-config`, `keldstone-cli`, `keldstone` contract metadata, generated clients |

## Wave A — complete

- `keldstone-jobs`: memory, SQLite, PostgreSQL, MySQL, and Redis backends; typed
  handlers; at-least-once worker loop with leases/heartbeats; retries/backoff;
  delayed/priority/unique jobs; bounded payloads; timeout cancellation; admin
  get/list/retry/cancel/purge; SQL transactional enqueue helpers; an opt-in
  `cron` UTC scheduler with slot-key deduplication; and the optional
  `maintenance` runner for named cleanup closures with explicit in-process or
  job-backed execution semantics.
- `keldstone-mail`: validated messages/attachments, capture/SMTP/HTTP transports,
  template rendering, and queued delivery through `keldstone-jobs`.
- `keldstone-notify`: email, signed webhook, and Slack fan-out with queued
  delivery and HMAC-SHA256 signature verification helpers.
- CLI `jobs` wrapper, full-starter worker/jobs binaries, CI Redis/database
  driver tests, cookbook/deployment coverage, ADR 0037, and the build-footprint
  script. The driver tests passed against local Redis 7, PostgreSQL 17, and
  MariaDB (MySQL-compatible) containers before cleanup.

## Wave B — complete

- Implemented and tested: core `Session::regenerate()`; `keldstone-auth-session`
  (accounts, password login, email verification, password reset, magic links,
  remember-me, logout-everywhere, session index, `AuthLayer`, JSON `AuthRouter`)
  and `keldstone-auth-sqlx` (fixed schema plus SQLite store tests); the full
  starter mounts the auth routes and fixed SQLx store.
- OAuth/OIDC login client and passkey/WebAuthn service APIs are implemented in
  `keldstone-auth-oauth` and `keldstone-auth-passkey`; OAuth login/account-linking
  routes, `AuthService::external_login`, passkey registration/login HTTP
  routes, PostgreSQL/MySQL auth-store driver tests, and a soft-authenticator
  registration/authentication fixture are present.

## Cross-cutting gates

The following are verified as of the final implementation round:

| Gate | Status | Evidence |
| --- | --- | --- |
| Core stays lean / optional companion crates | Passing | No new default `keldstone` dependencies; all capabilities are opt-in crates/features |
| Wave A driver coverage | Passing | Jobs tests passed against Redis 7, PostgreSQL 17, MariaDB |
| Wave B coverage | Passing | OAuth mock exchange, OAuth route/account linking, passkey routes, auth-session routes, SQLite + PostgreSQL + MySQL store tests, and a successful soft-authenticator fixture pass |
| Wave C coverage | Passing | Local, Redis, and PostgreSQL pub/sub tests pass; SSE/WebSocket bridges, Redis/PostgreSQL multi-node presence, and reconnect/degraded status implemented |
| Wave D coverage | Passing | Local/memory/OpenDAL storage with streaming, signed upload/download + range handling, post-upload hook, S3/GCS/Azure drivers, and provider presign |
| Wave E coverage | Passing | Config tests, doctor checks, starter smoke, and TS client tests (19) pass; SSE/NDJSON/raw-byte streaming clients and manifest v4 are implemented |
| CI / docs / hygiene | Passing | CI matrices, ADRs 0037–0042, integration/cookbook/deployment/release docs, footprint script; `target/` checked at wave boundaries |

Final focused regression run: core manifest (7), auth session (4), OAuth (3),
passkey (2), SQLite auth store (2), pub/sub (2 local), combined storage features
including upload/download/OpenDAL cloud (8), config (1), CLI (7), TypeScript
client (19), and starter smoke all passed; clippy passes for core, storage, and
pub/sub. PostgreSQL/MySQL auth-store and Redis/PostgreSQL pub/sub/presence
driver tests passed against local containers earlier in the effort. `target/`
reached 7.7 GiB and was cleaned; 89 GiB remained free.

No gate blockers remain for the approved Rust-first scope. Typed WebSocket
client generation is now covered by ADR 0044; Node adapter manifest v4/v5
export remains an explicit follow-up on the separate Node parity track.

## Wave C/D — complete

- `keldstone-pubsub`: local bounded broker, Redis Pub/Sub backend, local presence
  with TTL/join-leave diffs/drop guards, PostgreSQL LISTEN/NOTIFY backend, and
  local/Redis/Postgres tests; optional SSE/WebSocket bridges with an explicit
  WebSocket authorizer callback; Redis multi-node presence (`RedisPresence`)
  and PostgreSQL multi-node presence (`PostgresPresence`) with two-instance
  tests; Redis/PostgreSQL reconnect with backoff and `SubscriptionStatus`
  reporting, verified by a Redis listener-kill test.
- `keldstone-storage`: local/memory drivers, key safety, signed-upload token
  helper, signed direct upload raw handler, streaming put/get, and tests.
  Optional OpenDAL S3/GCS/Azure drivers with presigned read/write; signed
  download handler with single-range responses; async post-upload hook.

## Wave E — complete

- `keldstone-config` TOML/env loader, redacted `SecretString`, and tests.
- CLI `doctor [--json]` project-delegation/fallback checks; root and starter
  `AGENTS.md`; full-starter doctor binary and `config/default.toml`.
- Streaming response contract metadata/manifest v4 and generated SSE/NDJSON
  and raw-byte client methods are implemented (ADR 0042). Typed WebSocket
  routes and generated clients were later completed in the core expansion
  (ADR 0044); Node adapter manifest v4/v5 export remains a separate parity
  follow-up.
- No new default dependencies in `keldstone`; every capability is an opt-in
  companion crate or additive feature.
- Each wave adds a focused CI feature matrix, tests that do not require
  external accounts or production email, examples/cookbook updates, and an ADR.
- Each wave records build footprint and clears temporary build/test artifacts
  using `scripts/check-workspace-footprint.sh`; `target/` above 6 GiB or free
  disk below 10 GiB triggers cleanup before the next wave.
- Node parity claims are not expanded implicitly by these Rust-first waves.

## Core expansion — complete

- Safe route catalog, named-route URL rendering, `serve_metrics`, and
  route-template tracing labels (ADR 0043).
- Typed JSON WebSocket routes, manifest v5, OpenAPI extension, and generated
  TypeScript WebSocket clients (ADR 0044).
- Typed NDJSON streaming request bodies behind `streaming-input`, manifest v5,
  and generated streaming-request clients (ADR 0045).
- CSRF buffered URL-encoded form tokens; nested multipart file fields remain
  explicitly deferred (ADR 0046).

## Developer panel — phase 1 complete

- Optional `keldstone-panel` companion crate with an embedded, loopback-only
  dashboard for the safe route catalog, schema metadata, same-origin HTTP
  request testing, streaming response inspection, and manifest v5/OpenAPI
  downloads (ADR 0047).
- Typed and raw requests include JSON, URL-encoded, and multipart bodies,
  schema-derived input controls, file inputs, and best-effort NDJSON request
  streaming; SSE, NDJSON, and byte responses stream incrementally with bounded
  display and cancellation.
- No new dependencies or default features in core `keldstone`.
- Follow-through added WebSocket request testing, bounded in-memory request
  history, and browser-saved requests (ADR 0050). Request-log and
  metrics/trace views, background-job/storage/pubsub views, and standalone
  `keldstone panel` CLI hosting remain follow-ups.

## Developer workflow — complete

- Catalog-aware `keldstone routes --catalog` and starter exporter `--catalog`
  output with route kind, request streaming, and contract errors (ADR 0048).
- `keldstone new --with-panel` generates an opt-in debug-only panel mount in the
  starter `main`, keeping exporter/test catalogs free of panel routes.
- `keldstone dev` watches project inputs and rebuilds/restarts by default;
  `--no-watch` retains one-shot behavior.
- `keldstone client --check` detects missing or stale generated clients without
  modifying checked-in files.

## Developer workflow expansion — first slices complete

- Typed `ApiError` contracts and manifest v6; loopback-first `dev-errors`
  diagnostics; `keldstone explain`, `keldstone doctor --production`, and
  `keldstone check`; conservative `keldstone contract diff` and AsyncAPI export.
- App-owned generators, SQLx migration/db binary workflow, optional
  `keldstone-stack`/`keldstone-testkit`, embedded `keldstone-auth-ui`, Vite asset
  helpers in `keldstone-templates`, inbound `keldstone-webhook`, and optional
  `keldstone-tenancy`/`keldstone-flags`/`keldstone-telemetry` crates.
- Follow-through (ADR 0050) added loopback/custom-handler-aware dev pages,
  source locations, deprecation/sunset metadata and headers, `stack` and
  `fullstack` starters, SQLx/testkit fixtures, panel WebSocket testing and
  browser-saved requests, client watch and error-status aliases, config secret
  sources, auth email HTML, SQLx pagination, OTLP trace export, and upgrade
  backups.
- Remaining follow-ups: trace panel views, multi-language clients, a full
  workflow engine, runtime Vite plugin/HMR integration, transparent external
  HTTP interception, and broad upgrade codemods.

## Platform layer — first tranche complete

- `keldstone-sqlx` migration status/verify/rollback reporting and generated DB
  admin binaries; `keldstone-seaorm` SeaORM adapter (SQLx remains the canonical
  migration layer).
- `keldstone-stack` lifecycle hooks/modules, readiness integration, the
  `lifecycle` starter battery, `keldstone-jobs` worker shutdown handles, and the
  optional `housekeeping` bundle that registers common cleanup handles on a
  maintenance runner.
- API keys/PATs in `keldstone-auth-api-key` (memory + SQLx storage, middleware,
  scope guard, current-user management routes) and safe append-only audit
  events in `keldstone-audit` with auth-session/key hooks.
- `keldstone-http-client` buffered outbound client with bounded responses,
  opt-in idempotent retries, tracing feature, and safe errors.
- `keldstone-jobs` `outbox` feature: typed `OutboxEvent`/`OutboxRegistry` and
  transaction enqueue helpers over the existing durable jobs table (no separate
  relay or workflow engine).

## Battery composition and full-stack expansion — first tranche complete

- `keldstone new --with <battery>` composition with explicit template support,
  fullstack Vite dev sidecar, and generated-route/CRUD registration.
- Panel metadata request log/aggregates, saved header environments, and
  optional read-only jobs view.
- Auth UI OAuth provider links and passkey browser ceremonies.
- OTLP metrics/logs, safe job/mail spans, request-scoped stack services,
  reloadable config, SQLx CRUD/admin scaffolding, and existing jobs
  transaction helpers documented as the outbox pattern (ADR 0051).
