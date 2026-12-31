# ADR 0062: Maintenance tasks and the housekeeping bundle

- Status: accepted; implemented for 1.2.0
- Date: 2026-12-30

## Context

Sessions, idempotency rows, SAML replay entries, audit events, webhook
deliveries, and terminal job records all have explicit cleanup APIs, but each
application had to schedule them itself. A careless scheduler could run
destructive cleanup in every replica, delete records without an explicit
retention choice, or start work during application boot.

## Decision

- Add a `maintenance` feature to `keldstone-jobs` (it implies `cron`) with a
  small `Maintenance` runner for named async cleanup closures on UTC cron
  expressions. Registering a task validates its name and expression and starts
  nothing. Applications explicitly call `run_until(shutdown)` or poll
  `run_due()`.
- Offer two honest execution modes. `Maintenance::in_process()` runs closures
  directly with no cross-instance deduplication. `Maintenance::job_backed`
  uses the existing `Scheduler` slot unique keys to enqueue one job per due
  slot on a dedicated queue, and owns a worker that dispatches the job to a
  registered closure. Slot scheduling is deduplicated across instances sharing
  the backend; execution remains at-least-once, so tasks must be idempotent.
  Every instance whose worker can claim the maintenance queue must register the
  same task names. Failures and panics are logged and isolated; one failed
  task does not stop the others.
- Add an umbrella `housekeeping` feature to `keldstone-stack` (with granular
  `housekeeping-core`, `housekeeping-sqlx`, `housekeeping-saml`,
  `housekeeping-audit`, and `housekeeping-webhooks` features). The builder
  accepts explicit handles and one `Housekeeping::register` call adds the
  configured tasks to a `Maintenance` runner. No dependency cycles are
  introduced: the stack depends on companion crates, never the reverse, and a
  closure/task registration API remains available for stores without an
  adapter.
- Use safe defaults. Expired-row cleanups only delete rows their owning store
  already marks expired. Audit retention requires an explicit `AuditRetention`
  age (and optional count) because no default deletion policy is safe for
  audit data. Webhook retention uses the webhooks crate's recommended,
  bounded, terminal-only policy. Job purge removes terminal jobs finished
  before a configurable retention (seven days by default) and never touches
  queued or running jobs; per-job `JobOptions::retention` is not consulted.
  All rolling cutoffs use the runner's injected clock.
- When the `housekeeping-webhooks` adapter is enabled, an application can also
  register the bounded webhook delivery reconciliation sweep with
  `Housekeeping::webhooks_reconcile`. It is a separate opt-in handle on the
  webhook schedule; `.webhooks()` continues to schedule retention only.

## Consequences

- Applications gain a supported way to schedule the existing cleanup APIs
  without adding a scheduler or silently duplicating cleanup across replicas.
- In-process maintenance remains single-instance-only. Job-backed maintenance
  requires all instances to register the same task names, and its worker
  execution is still at-least-once.
- The runner supplies no per-task timeout or batching; cleanup implementations
  remain responsible for bounded work. APIs without a batch limit can remove
  many rows in one run, so operators should schedule them off-peak and use
  explicit limits where available.
- All 1.1.x APIs remain compatible. The new capabilities are additive,
  feature-gated, and no version, commit, tag, or publication is implied.
