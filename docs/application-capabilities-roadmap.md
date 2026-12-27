# Rustify application capability roadmap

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
| A | Background jobs, scheduler, mail, notifications | Complete | `rustify-jobs`, `rustify-mail`, `rustify-notify` |
| B | Interactive auth: sessions, email flows, OAuth/OIDC, passkeys | Complete | `rustify-auth-session`, `rustify-auth-oauth`, `rustify-auth-passkey`, `rustify-auth-sqlx` |
| C | Cross-node pub/sub and presence | Complete | `rustify-pubsub` |
| D | Object storage and direct uploads | Complete | `rustify-storage` |
| E | Typed config, diagnostics, docs, streaming clients | Complete | `rustify-config`, `rustify-cli`, `rustify` contract metadata, generated clients |

## Wave A — complete

- `rustify-jobs`: memory, SQLite, PostgreSQL, MySQL, and Redis backends; typed
  handlers; at-least-once worker loop with leases/heartbeats; retries/backoff;
  delayed/priority/unique jobs; bounded payloads; timeout cancellation; admin
  get/list/retry/cancel/purge; SQL transactional enqueue helpers; and an opt-in
  `cron` UTC scheduler with slot-key deduplication.
- `rustify-mail`: validated messages/attachments, capture/SMTP/HTTP transports,
  template rendering, and queued delivery through `rustify-jobs`.
- `rustify-notify`: email, signed webhook, and Slack fan-out with queued
  delivery and HMAC-SHA256 signature verification helpers.
- CLI `jobs` wrapper, full-starter worker/jobs binaries, CI Redis/database
  driver tests, cookbook/deployment coverage, ADR 0037, and the build-footprint
  script. The driver tests passed against local Redis 7, PostgreSQL 17, and
  MariaDB (MySQL-compatible) containers before cleanup.

## Wave B — complete

- Implemented and tested: core `Session::regenerate()`; `rustify-auth-session`
  (accounts, password login, email verification, password reset, magic links,
  remember-me, logout-everywhere, session index, `AuthLayer`, JSON `AuthRouter`)
  and `rustify-auth-sqlx` (fixed schema plus SQLite store tests); the full
  starter mounts the auth routes and fixed SQLx store.
- OAuth/OIDC login client and passkey/WebAuthn service APIs are implemented in
  `rustify-auth-oauth` and `rustify-auth-passkey`; OAuth login/account-linking
  routes, `AuthService::external_login`, passkey registration/login HTTP
  routes, PostgreSQL/MySQL auth-store driver tests, and a soft-authenticator
  registration/authentication fixture are present.

## Cross-cutting gates

The following are verified as of the final implementation round:

| Gate | Status | Evidence |
| --- | --- | --- |
| Core stays lean / optional companion crates | Passing | No new default `rustify` dependencies; all capabilities are opt-in crates/features |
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

- `rustify-pubsub`: local bounded broker, Redis Pub/Sub backend, local presence
  with TTL/join-leave diffs/drop guards, PostgreSQL LISTEN/NOTIFY backend, and
  local/Redis/Postgres tests; optional SSE/WebSocket bridges with an explicit
  WebSocket authorizer callback; Redis multi-node presence (`RedisPresence`)
  and PostgreSQL multi-node presence (`PostgresPresence`) with two-instance
  tests; Redis/PostgreSQL reconnect with backoff and `SubscriptionStatus`
  reporting, verified by a Redis listener-kill test.
- `rustify-storage`: local/memory drivers, key safety, signed-upload token
  helper, signed direct upload raw handler, streaming put/get, and tests.
  Optional OpenDAL S3/GCS/Azure drivers with presigned read/write; signed
  download handler with single-range responses; async post-upload hook.

## Wave E — complete

- `rustify-config` TOML/env loader, redacted `SecretString`, and tests.
- CLI `doctor [--json]` project-delegation/fallback checks; root and starter
  `AGENTS.md`; full-starter doctor binary and `config/default.toml`.
- Streaming response contract metadata/manifest v4 and generated SSE/NDJSON
  and raw-byte client methods are implemented (ADR 0042). Typed WebSocket
  routes and generated clients were later completed in the core expansion
  (ADR 0044); Node adapter manifest v4/v5 export remains a separate parity
  follow-up.
- No new default dependencies in `rustify`; every capability is an opt-in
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
