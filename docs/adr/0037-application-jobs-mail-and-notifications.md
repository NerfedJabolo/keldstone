# ADR 0037: Background jobs, scheduler, mail, and notifications

- Status: Accepted
- Date: 2026-12-27
- Scope: Wave A of the post-1.0 application capability expansion
- Related: [Capability roadmap](../application-capabilities-roadmap.md), [Post-M6 roadmap](../post-m6-roadmap.md)

## Context

Keldstone deliberately keeps background processing out of the core framework.
Applications currently need to choose, wire, and operate their own queue,
scheduler, and mail delivery stack. The application capability expansion adds
these as optional official companion crates without changing the default
`keldstone` dependency graph or the Node adapter parity program.

The plan called for an Apalis compatibility spike before committing to an
engine. The spike found that Apalis 1.5's ready-made persistence crates do not
fit the workspace's dependency policy:

- `apalis-sqlite` 1.4, `apalis-postgres` 1.3, and `apalis-mysql` 1.6 require
  SQLx 0.9. SQLx 0.9 requires Rust 1.94, while the workspace MSRV is 1.89, and
  it would duplicate the SQLx 0.8 family already used by `keldstone-sqlx`.
- `apalis-redis` 1.5 requires redis 1.8, while the workspace and
  `keldstone-redis` use redis 0.32. That would introduce a second heavy Redis
  client version.

Adopting those backends would either raise the workspace MSRV and duplicate
heavy database clients or force an unrelated upgrade of the existing SQLx and
Redis integrations. Both conflict with the approved build/disk-hygiene rule.

## Decisions

1. **Use a small first-party runtime and backend layer in `keldstone-jobs`.**
   The public API is Keldstone-native and owns job identity, queueing, leases,
   retries/backoff, unique jobs, scheduling, admin operations, and bounded
   payload handling. It does not depend on Apalis. SQL backends use the
   existing SQLx 0.8 stack and Redis uses the existing redis 0.32 stack.
2. **Delivery is at-least-once.** A handler can run more than once after a
   crash, lease expiry, or worker failure, so handlers must be idempotent.
   Successful completion, permanent failure, cancellation, and terminal
   retention states are recorded separately from queued/running work.
3. **SQL transactional enqueue is first-class.** SQL backends expose enqueue
   helpers that accept the existing SQLx transaction so application data and a
   job can be committed together. Redis enqueue is not coordinated with a SQL
   transaction and is documented as such.
4. **Scheduler slots are deduplicated.** Cron schedules use UTC, enqueue a job
   with a unique key tied to the schedule name and slot, and do not catch up
   missed slots by default. Multiple workers can run the scheduler without
   duplicating a slot when the backend supports unique jobs.
5. **The backend matrix is an explicit gate.** Memory and SQLite backends are
   implemented first, with PostgreSQL, MySQL, and Redis feature-gated behind
   the same Keldstone backend contract. A backend is not advertised until its
   integration tests and admin operations are covered; unsupported operations
   return a clear error rather than silently changing semantics.
6. **Mail and notifications are separate optional crates.** `keldstone-mail`
   owns message construction, transports, templates, and capture testing.
   `keldstone-notify` owns email, signed-webhook, and Slack channel fan-out and
   can queue delivery through `keldstone-jobs`. Neither crate is a default core
   feature, and no framework HTML page/UI is added.
7. **Bounded by default.** Job payloads, attachments, in-flight work, retries,
   leases, and retained admin records have explicit limits. Handler errors are
   stored in bounded form and are never logged as a substitute for structured
   tracing. Provider credentials are never included in errors or debug output.

## Consequences

- Applications can compose a worker binary with cloneable `JobClient` handles
  and application-owned state without a global service locator.
- The existing SQLx/Redis integrations remain on one version each and the
  default `keldstone` build gains no dependency.
- The jobs engine is smaller than a general-purpose task framework and is
  intentionally scoped to durable application jobs; durable workflows and
  distributed exactly-once execution are not promised.
- Any future move to Apalis backends requires a new ADR with MSRV, dependency,
  and parity evidence.

## Implementation progress

- Memory and SQLite jobs backends, worker runtime, admin API, and the opt-in
  `cron` scheduler are implemented with focused tests.
- `keldstone-mail` (memory, SMTP, HTTP, jobs, templates) and `keldstone-notify`
  (email, signed webhook, Slack, jobs) are implemented and tested with local
  fixtures.
- PostgreSQL and MySQL backend adapters compile against the shared SQLx 0.8
  family with env-gated driver tests and CI service steps; their driver and
  transactional-enqueue tests passed against local PostgreSQL 17 and
  MariaDB containers.
- The CLI `jobs` wrapper and full-starter worker/jobs binaries are implemented.
- The Redis backend uses atomic Lua scripts over hashes/sorted sets and passed
  the expanded round-trip, unique, delayed, retry, and admin test against a
  local Redis 7 container. Redis enqueue is deliberately not coordinated with
  application SQL transactions.
- SQL transactional enqueue helpers for SQLite, PostgreSQL, and MySQL are
  implemented; the SQLite helper is covered by commit/rollback tests.
- The Wave A gate is closed with Redis/PostgreSQL/MySQL CI service tests and
  the expanded local driver verification.
