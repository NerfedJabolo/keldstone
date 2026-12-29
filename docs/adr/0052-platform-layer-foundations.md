# 0052. Platform-layer foundations: migrations, lifecycle, auth audit, HTTP client, and outbox

- Status: Accepted
- Date: 2026-12-28

## Context

Keldstone's HTTP layer is mature, but applications still need explicit answers for
database migrations, startup/shutdown ordering, machine auth and audit,
outbound HTTP calls, and transactional event delivery. Adding all of these to
the core facade would break its lean default dependency graph.

## Decisions

1. **Database layer.** `keldstone-sqlx` remains the canonical migration runner
   and SQL layer. Its `migrate` feature reports applied/pending/dirty/missing/
   mismatch states, verifies checksums, and performs explicit SQLx reversible
   rollback. Generated `db` binaries wrap this API. `keldstone-seaorm` is the
   first official ORM adapter and shares SQLx's database; SeaORM entities and
   queries remain application-owned. Diesel is not an official adapter in this
   wave.
2. **Lifecycle.** Lifecycle orchestration lives in `keldstone-stack`, not core.
   Hooks start in registration order, roll back in reverse on startup failure,
   and stop in reverse with error aggregation. Modules are explicit service and
   hook composition, not reflection or a runtime dependency graph.
3. **API keys and audit.** API keys are separate credentials, not sessions or
   JWTs: public ids plus high-entropy secrets, storing only SHA-256 digests,
   with middleware, scope checks, and current-user management routes. Audit
   events are safe append-only records with application-controlled metadata;
   secrets, tokens, cookies, bodies, and auth headers are never recorded by
   framework integrations.
4. **Outbound HTTP.** The optional client is buffered-first, opts into retries
   only for idempotent requests, bounds response bodies, and keeps credentials
   and bodies out of diagnostics. It does not transparently intercept
   application-owned clients.
5. **Outbox.** The jobs table is the durable outbox. Typed `OutboxEvent`
   values and topic handlers use existing retries, leases, and transaction
   enqueue helpers; there is no second relay table or exactly-once guarantee.
   A workflow engine remains out of scope.

## Consequences

Core stays dependency-free and optional crates own their storage/protocol
connections. New SQL driver and feature combinations must be tested behind
feature gates. Migration rollback remains explicit and forward migrations are
still the default. Applications remain responsible for idempotent outbox
handlers, API-key/admin policy, audit retention, and SeaORM entity generation.
