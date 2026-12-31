# keldstone-stack

Optional application context and service wiring for Keldstone.

```rust
use keldstone_stack::AppContext;

let context = AppContext::builder(())
    .with_service("database")
    .build();
let _app = keldstone::App::new(context);
```

Services are opt-in, stored by type, and retrieved with typed accessors. Feature
flags add config loading, SQLx, jobs, mail, storage, and panel helpers,
including memory-service constructors for tests and starters. The `scope`
feature adds `ScopeLayer`/`RequestScope` for request-local services.
`keldstone new
--template stack` wires these into a runnable SQLite-backed starter. Heavy
companions stay optional; `keldstone` itself gains no dependencies.

## Housekeeping

The optional `housekeeping` feature is a one-call bundle for common cleanup
handles. It wires explicit handles into a
[`keldstone_jobs::Maintenance`](../keldstone-jobs/README.md#maintenance-tasks)
runner with `Housekeeping::register`:

```rust
use std::time::Duration;

use keldstone_jobs::Maintenance;
use keldstone_stack::{AuditRetention, Housekeeping};

// `jobs`, `clock`, `session_store`, `idempotency_store`, `saml_service`,
// `audit_log`, and `webhooks` are application-owned handles.
let mut maintenance = Maintenance::job_backed(jobs.clone()).with_clock(clock);
Housekeeping::new()
    .sessions(session_store)
    .idempotency(idempotency_store)
    .saml(saml_service)
    .audit(
        audit_log,
        AuditRetention::new(Duration::from_secs(90 * 24 * 60 * 60)),
    )
    .webhooks(webhooks.clone())
    .webhooks_reconcile(webhooks)
    .jobs(jobs)
    .register(&mut maintenance)?;
// Nothing has run yet. Start explicitly with the application's shutdown future.
maintenance.run_until(shutdown).await?;
```

The umbrella feature enables the optional adapters; use `housekeeping-core`
(closure/task registration plus job and custom tasks), `housekeeping-sqlx`
(sessions and idempotency), `housekeeping-saml`, `housekeeping-audit`, or
`housekeeping-webhooks` to compile only the parts an application needs. Missing
handles are not registered; `Housekeeping::task(name, schedule, closure)` is the
escape hatch for other cleanups. No task starts at startup: the application must
call `Maintenance::run_until` with its shutdown future (or poll `run_due`).

Default UTC schedules and retention:

| Task | Default schedule | Default behavior |
| --- | --- | --- |
| SQLx sessions | `0 15 * * * *` (hourly at :15) | Deletes only rows already expired by the store clock. |
| SQLx idempotency | `0 25 * * * *` (hourly at :25) | Deletes only rows already expired by the store clock. |
| SAML replay | `0 35 * * * *` (hourly at :35) | Deletes only entries already expired by the service clock. |
| Audit | `0 17 3 * * *` (daily 03:17) | Requires an explicit `AuditRetention`; there is no default deletion policy. |
| Webhook deliveries | `0 27 3 * * *` (daily 03:27) | Recommended policy: terminal records only, older than 30 days, keep 1,000 newest per endpoint, at most 10,000 removals per run. |
| Webhook delivery reconciliation | `0 27 3 * * *` (same webhook schedule) | Opt-in via `Housekeeping::webhooks_reconcile`. Re-enqueues at most 100 non-terminal deliveries with no recorded job id; never deletes or changes terminal rows. |
| Terminal jobs | `0 37 3 * * *` (daily 03:37) | Purges terminal jobs finished before the configured retention (7 days by default). Queued/running jobs are never touched; per-job retention metadata is not consulted. |

Webhook retention and reconciliation are independent handles. Calling
`.webhooks(dispatcher)` schedules only retention; call
`.webhooks_reconcile(dispatcher)` as well to schedule recovery of delivery rows
left without a job id after a crash or failed job-id update. Both use
`HousekeepingConfig::webhooks_schedule`, and both remain inert until the
application explicitly starts the maintenance runner.

All rolling cutoffs use the maintenance runner's injected clock; pass the same
clock to the stores, SAML service, webhook dispatcher, and job client for
consistent results. The default bundle is not a general-purpose scheduler:
cleanup APIs without a batch parameter can remove many rows in one statement.
Schedule them off-peak, configure explicit limits where the owning crate offers
them (webhook retention and reconciliation are bounded), and add custom tasks
for extra bounds. The maintenance runner provides no per-task timeout.
