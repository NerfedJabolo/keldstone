# keldstone-jobs

Durable background jobs and scheduling for Keldstone: typed serializable jobs,
worker loops with leases and heartbeats, retries/backoff, delayed and unique
jobs, per-queue concurrency and rate controls, admin
inspection/retry/cancel/purge, cron scheduling, and a transactional outbox
built on the same queue.

The default in-memory backend is for tests and single-process applications.
SQLite, PostgreSQL, MySQL, and Redis backends are opt-in features.

## Cargo features

| Feature | Adds |
| --- | --- |
| `memory` (default) | `JobClient::memory`/`memory_with_clock`, non-durable; supports in-process worker wakeups. |
| `sqlite` | SQLite backend, `setup_sqlite`, exported table DDL, and transaction enqueue helpers. |
| `postgres` | PostgreSQL backend, `setup_postgres`, transaction enqueue helpers, and LISTEN/NOTIFY worker wakeups. |
| `mysql` | MySQL backend, `setup_mysql`, and transaction enqueue helpers. |
| `redis` | Redis backend with atomic Lua operations and prefix support. |
| `cron` | `Scheduler` for UTC cron expressions. |
| `maintenance` | `Maintenance` runner for named cleanup closures on UTC cron schedules; implies `cron`. |
| `outbox` | `OutboxEvent`, `OutboxRegistry`, and transactional enqueue helpers (with a SQL backend). |
| `otel` | W3C trace-context fields on jobs via `keldstone-trace`. |

## Quick start

```rust
use keldstone_jobs::{Job, JobClient, JobResult, Worker};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct SendWelcome {
    user_id: String,
}

impl Job for SendWelcome {
    const NAME: &'static str = "send_welcome";
}

async fn example() -> JobResult<()> {
    let client = JobClient::memory();
    let worker = Worker::new(client.clone(), ())
        .register::<SendWelcome, _, _>(|_context, job| async move {
            println!("welcome {}", job.user_id);
            Ok(())
        });

    client
        .enqueue(SendWelcome {
            user_id: "u_1".into(),
        })
        .await?;
    worker.run_once().await?;
    Ok(())
}
```

`Job::NAME` is the stable stored identifier; keep it stable across releases.
`Worker` registers typed handlers, consumes only its configured queues
(default: `default`), and bounds concurrency. Code that must survive a request
belongs in a job, not in an ad-hoc retry loop.

## Backends and schema

- **SQLite:** `setup_sqlite(&pool).await?` then `JobClient::sqlite(pool)`. The
  exported `SQLITE_JOBS_TABLE_SQL`/`SQLITE_JOBS_INDEX_SQL` constants carry the
  schema. For PostgreSQL and MySQL, call `setup_postgres`/`setup_mysql` and use
  `JobClient::postgres`/`mysql`. Queue rate limits use the
  `keldstone_jobs_queue_state` table; `SQLITE_JOBS_QUEUE_STATE_TABLE_SQL` and
  the `POSTGRES_JOBS_QUEUE_STATE_TABLE_SQL`/`MYSQL_JOBS_QUEUE_STATE_TABLE_SQL`
  constants carry its DDL and the setup helpers create it. Custom migrations
  must create it before a worker enables queue rate limits.
- **Redis:** `JobClient::redis(url).await?` or `redis_with_prefix`. Enqueueing
  is atomic per Redis operation but is not coordinated with SQL transactions;
  use the SQL transaction helpers when application data must commit with the
  job.
- **In-memory:** single-process only; jobs are lost when the process exits.
- Applications own pools, Redis URLs, credentials, and migrations. SQL backends
  use the existing SQLx 0.9 family; apply the jobs schema through your normal
  migration process rather than relying on startup ad hoc DDL.

## Unique keys

`JobOptions::unique_key` deduplicates jobs while an existing job with that key
is active (queued or running), and, when `unique_for` is set, until that window
expires from enqueue time. Keys are compared exactly. Concurrent enqueues of
the same key behave as follows:

| Backend | Concurrent enqueues of the same key |
| --- | --- |
| Memory | Serialized by the backend mutex inside one process. |
| SQLite | Serialized by SQLite's writer lock. `JobClient` enqueues start a `BEGIN IMMEDIATE` transaction; a caller-owned transaction keeps its own mode, so concurrent writers can fail with `SQLITE_BUSY` instead of inserting a duplicate and should be retried. |
| PostgreSQL | The lookup and insert run under a transaction-scoped advisory lock keyed by the unique key, so concurrent writers on any connection or process using this version return the same active job. Requires PostgreSQL 11+ (`hashtextextended`). The lock is released on commit or rollback, including for the transactional helpers. Writers still running an older version of this crate do not take the lock during a rolling upgrade. |
| MySQL | The lookup and insert are separate statements in the caller's transaction, and no safe transaction-scoped lock is available without changing the schema. Concurrent enqueues from different connections or processes can both insert and return different job ids. |
| Redis | The lookup, insert, and unique index update are one Lua script, so they are atomic. |

MySQL compares unique keys as binary data instead of relying on the column
collation, so the default case- and accent-insensitive collations do not merge
distinct keys. That makes key comparison consistent with the other backends, but
it does not make the check-and-insert atomic. Where cross-process unique-key
deduplication is required on MySQL, add an application-owned idempotency row
with a unique constraint in the same transaction (use
`enqueue_in_mysql_transaction`) or choose another backend.

The scheduler and job-backed maintenance runners use unique keys for slot
deduplication and therefore inherit these backend guarantees.

## Clock injection

`JobClient::memory_with_clock`, `sqlite_with_clock`, `postgres_with_clock`,
`mysql_with_clock`, and `redis_with_clock` build clients whose enqueue, claim,
retry, rate-window, and admin timestamps use the supplied `keldstone_clock`
clock. `JobClient::clock` exposes that clock, while `Scheduler::with_clock` and
`Maintenance::with_clock` accept the same clock for due-slot calculations.

The original SQL transaction enqueue helpers
(`enqueue_in_*_transaction` and the outbox `enqueue_*_transaction` wrappers)
keep their system-clock defaults. When the client or worker uses an injected
clock, enqueue with the matching `enqueue_in_*_transaction_with_clock` or
`enqueue_*_transaction_with_clock` helper so `created_at`, `run_at`, and unique
windows agree with the worker:

```rust
use keldstone_jobs::{JobOptions, enqueue_in_sqlite_transaction_with_clock};

async fn enqueue_welcome(
    pool: &sqlx::SqlitePool,
    client: &keldstone_jobs::JobClient,
    job: SendWelcome,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut transaction = pool.begin().await?;
    enqueue_in_sqlite_transaction_with_clock(
        &mut transaction,
        job,
        JobOptions::default(),
        client.clock(),
    )
    .await?;
    transaction.commit().await?;
    Ok(())
}
```

## Worker wakeups

Idle workers poll every `poll_interval` by default. Opt in to best-effort
backend hints for lower dispatch latency:

```rust
let worker = Worker::new(client.clone(), state)
    .wakeups(true)
    .poll_interval(Duration::from_secs(5));
```

- **Memory:** in-process wakeup hints for workers sharing one client; every
  waiting worker is signalled and the normal claim decides who runs the job.
- **PostgreSQL (`postgres` feature):** ordinary client enqueues and the
  transactional enqueue helpers issue a transaction-scoped `NOTIFY` with an
  empty payload on the fixed channel `keldstone_jobs_wakeup`
  (`POSTGRES_JOBS_WAKEUP_CHANNEL`). Opted-in workers `LISTEN` on that channel.
  `LISTEN` is scoped to the active PostgreSQL database, and the listener
  ignores other channels. No job id, queue, payload, or secret is sent.
- **SQLite, MySQL, and Redis:** no wakeup capability; keep polling. Setting
  `.wakeups(true)` is harmless and still polls.

Wakeups are hints, never a delivery mechanism. A woken worker claims from the
backend exactly as it does after a poll, and it still polls every
`poll_interval`. Claim leases, unique keys, retries, delayed jobs, lease
recovery, and queue filtering are unchanged. A notification can wake a worker
for another queue or a job that is not due yet; the following claim simply
finds nothing. If a notification is missed, the next poll recovers it. Delayed
jobs become claimable (and retries/admin requeues become visible) only when the
poll observes them, so choose `poll_interval` for that worst-case latency.

The PostgreSQL listener is shared by all opted-in workers created from one
client and owns one dedicated connection built from the pool's connect options;
it does not consume a connection from the application pool. It starts on the
first opted-in worker, reconnects after a lost connection with exponential
backoff from 200 ms up to 5 s, and publishes a catch-up hint after every
connect so work enqueued while it was down is claimed promptly. Listener
failures are logged without connection strings or job data. The listener task
is owned by the client: stopping a worker cancels its idle wait promptly and
then drains in-flight jobs (it never waits for the poll interval), while the
listener stays available for other workers until all clones of the client are
dropped.

`Worker::wakeups(false)` (the default) preserves polling-only behavior, and a
backend without a wakeup capability keeps polling even when wakeups are
requested.

The PostgreSQL wakeup path has an env-gated integration test
(`KELDSTONE_TEST_POSTGRES_URL`) covering dispatch, transactional enqueues, and
listener reconnect/catch-up; it returns without doing work when the variable is
unset.

## Queue concurrency and rate limits

`Worker::queue_concurrency` bounds in-flight jobs for one queue, and
`Worker::queue_rate_limit` bounds job starts for one queue:

```rust
use std::time::Duration;

let worker = Worker::new(client.clone(), state)
    .queues(["default", "emails"])
    .queue_concurrency("emails", 4)?
    .queue_rate_limit("emails", 100, Duration::from_secs(60))?
    .register::<SendWelcome, _, _>(/* ... */);
```

Both methods validate eagerly and return `JobResult<Self>`; `0` concurrency,
`0` jobs per interval, intervals below 1 ms or too large for an `i64`
millisecond count, queue names over 255 bytes, and concurrency values over
`u32::MAX` return an error instead of silently disabling a limit. Calling a
method again replaces that limit for the queue and preserves the other limit.
The limits combine with `Worker::concurrency`: every configured bound must
allow a claim. Existing workers that configure no queue limits are unchanged.

The backend claim enforces the limits atomically against shared queue state, so
they are **queue-wide for workers sharing that state**:

| Backend | Shared scope |
| --- | --- |
| Memory | Workers sharing one `JobClient` (and its clones). |
| SQLite, PostgreSQL, MySQL | Workers sharing the same jobs database. |
| Redis | Workers sharing the same key prefix, including other processes. |

Limits are claim-time policy, not durable queue configuration. **Every worker
that consumes a queue must configure the same limits**; a worker without them
can still claim jobs from that queue and bypass the limit. Different limits on
different workers are applied in each claim and are not merged or persisted.
Queue filtering is unchanged: a worker still claims only its configured
queues, and configuring a limit for a queue the worker does not consume has no
effect. A limited queue is skipped so other allowed queues can proceed, and an
idle worker keeps polling on `poll_interval`; a worker waiting for queue
concurrency capacity also wakes promptly when one of its in-flight jobs
finishes.

Semantics:

- **Concurrency** counts running jobs in the queue across workers sharing the
  backend state. Jobs that are queued, delayed, completed, cancelled, or failed
  do not count. Lease recovery runs before the count, so expired leases do not
  permanently consume capacity.
- **Rate** allows at most `max_jobs` claims per fixed interval. Windows are
  aligned to Unix-epoch boundaries using the backend's injected clock, so
  `memory_with_clock`, `sqlite_with_clock`, `*_with_clock`, and Redis
  `redis_with_clock` clients make windows deterministic in tests. Fixed windows
  permit a burst at each boundary. Each claim counts as a start, including
  retries and attempts whose lease later expires.
- Both limits can be configured for one queue; both must pass. If no queue
  satisfies its limits, the claim returns no job and work remains queued for a
  later poll (or when a rate window resets).

Schema notes:

- SQL backends store fixed-window rate state in `keldstone_jobs_queue_state`.
  Concurrency is counted from running rows in `keldstone_jobs`. The setup
  helpers create the new table; SQLite exports
  `SQLITE_JOBS_QUEUE_STATE_TABLE_SQL`, and PostgreSQL/MySQL export
  `POSTGRES_JOBS_QUEUE_STATE_TABLE_SQL`/`MYSQL_JOBS_QUEUE_STATE_TABLE_SQL`.
  Claiming with a rate limit when the table is missing fails closed with a
  backend error.
- Redis maintains a per-queue running counter and a per-queue rate window key
  under the client prefix. Jobs that were already running in Redis when a
  binary that predates these counters started are not counted toward queue
  concurrency until they complete or expire; avoid enabling queue concurrency
  on a Redis queue with pre-existing in-flight jobs, or allow for that
  over-admission window during a rolling upgrade. If Redis loses its data, both
  jobs and limiter state can reset according to the configured persistence.

The concurrency and rate paths have deterministic unit tests for memory and
SQLite, plus env-gated live tests for Redis, PostgreSQL, and MySQL
(`KELDSTONE_REDIS_URL`, `KELDSTONE_TEST_POSTGRES_URL`, and
`KELDSTONE_TEST_MYSQL_URL`) that verify coordination across separate clients.

## Scheduling, outbox, and admin

- `Scheduler::new(client)` registers typed cron jobs. Cron expressions are UTC;
  each slot uses a unique key so workers do not duplicate a slot. Missed slots
  are not caught up after downtime.
- With `outbox`, enqueue `OutboxEvent` inside the same SQL transaction as the
  business write using `enqueue_sqlite_transaction`,
  `enqueue_postgres_transaction`, or `enqueue_mysql_transaction`; when using an
  injected clock, use the matching `*_with_clock` wrapper. Register topic
  handlers with `OutboxRegistry::register` and mount the registry on a worker
  with `OutboxRegistry::mount`.
- `JobClient` exposes `get`, `list`, `retry`, `cancel`, and `purge` for admin
  tooling. The `keldstone` CLI's `jobs` command delegates to a project
  `src/bin/jobs.rs` binary.
- Workers stop claiming when their shutdown future resolves and drain in-flight
  jobs. A `WorkerHandle` from `spawn_until` does not stop its worker when
  dropped; call `shutdown` during application shutdown. A handler panic stops
  that job's lease heartbeat and cancels its handler cancellation token, so
  the job becomes reclaimable after its lease expires; `run_once` still
  propagates a handler panic to its caller. Dropping a worker future also
  stops the heartbeat of the jobs it owns instead of renewing a dead lease.

## Maintenance tasks

The optional `maintenance` feature (it implies `cron`) adds `Maintenance`, a
small runner for named async cleanup closures. Registering a task validates its
name and UTC cron expression; nothing runs until the application explicitly
starts the runner with `run_until(shutdown)` (or polls it with `run_due` for
application-driven loops and deterministic tests).

```rust
use keldstone_jobs::{BoxError, Maintenance};

let mut maintenance = Maintenance::job_backed(jobs.clone()).with_clock(clock);
maintenance.task("sessions", "0 15 * * * *", move || {
    let store = session_store.clone();
    async move {
        store
            .purge_expired()
            .await
            .map_err(|error| Box::new(error) as BoxError)
    }
})?;
maintenance.run_until(shutdown).await?;
```

`run_due` handles at most one due slot per task per call; missed slots are not
caught up. Every task receives an injected clock through `with_clock` (used for
schedule calculations and due checks), and `Maintenance::clock` exposes it to
cleanup code. For job-backed runners, build the `JobClient` with the same clock
when job timestamps and due-slot timing must agree. A task that returns an error or panics is logged and isolated;
remaining due tasks still run. Tasks execute one at a time, and the runner
provides no per-task timeout, so cleanup code must bound its own work. On
shutdown the in-process runner waits for the currently running task to finish.

### Execution modes and multi-instance behavior

- `Maintenance::in_process()` executes due closures directly in this process.
  It has no cross-instance deduplication: every started runner executes every
  due task. Use it for a single instance, or for tasks that are safe to run
  concurrently and are idempotent.
- `Maintenance::job_backed(client)` registers every task with `Scheduler`. Each
  due slot enqueues one `keldstone_maintenance_task` job on the dedicated
  `keldstone_maintenance` queue with the scheduler's slot unique key. Runners
  that share the job backend and register the same task names and schedules
  therefore deduplicate a slot across instances (the scheduler's unique window
  is 24 hours), subject to the backend's [unique-key concurrency
  guarantees](#unique-keys). The runner also owns a worker for that queue with
  concurrency one; all instances whose worker may claim maintenance jobs must
  register the same task names, or an unknown task fails as an unhandled job.
  Jobs use one attempt per slot (`max_attempts = 1`), so a failed cleanup is
  retried by the next scheduled slot rather than by job retries; terminal
  maintenance job records use the ordinary seven-day retention. Execution is
  still at-least-once through worker crashes or lease expiry, so tasks must be
  idempotent.
- `run_until(shutdown)` stops scheduling when shutdown resolves and drains the
  worker's in-flight jobs. Dropping the future instead cancels the current
  in-process task (and, for job-backed runners, the worker's in-flight job
  futures).

## Guarantees and limits

- Delivery is **at-least-once**. Handlers must be idempotent and may see a
  duplicate after a retry, lease expiry, or crash. There is no exactly-once
  execution, workflow engine, or distributed transaction across SQL and Redis.
- Wakeups are best-effort hints and do not change delivery guarantees:
  workers still claim atomically from the backend and poll periodically. See
  [Worker wakeups](#worker-wakeups).
- Handlers run with bounded concurrency and should be panic-free and
  idempotent. `Worker::concurrency` bounds one worker, while
  `Worker::queue_concurrency` and `Worker::queue_rate_limit` bound a queue
  across workers sharing the backend state; see
  [Queue concurrency and rate limits](#queue-concurrency-and-rate-limits) for
  the configuration-consistency requirement. Retries use exponential backoff.
  `JobOptions` controls queue, priority, delay, attempts, backoff, timeout,
  unique keys, and terminal-record retention; jobs default to a 64 KiB
  serialized payload limit (override with `JobClient::with_max_payload_bytes`).
  Limits are not a replacement for idempotency and do not guarantee exactly-once
  execution.
- Unique keys deduplicate active jobs and can bound the deduplication lifetime
  with `unique_for`; they are not a general exactly-once mechanism. See
  [Unique keys](#unique-keys) for the per-backend concurrency guarantees.
- Outbox events are also at-least-once. Consumers should deduplicate by
  `event_id`. Transactional enqueue helpers are the supported outbox pattern;
  no second outbox engine is included.
- The default in-memory client does not survive process exit. Use a SQL backend
  or Redis for durable work.
- Jobs carry only serialized `serde` payloads. Do not place secrets, tokens, or
  unnecessary message bodies in payloads or error messages; application code
  owns logging redaction.

## Documentation

- [Background jobs and scheduling](../../docs/integrations.md#background-jobs-and-scheduling),
  [cookbook](../../docs/cookbook.md#background-jobs-and-mail), and
  [durable work, outbox, and webhooks](../../docs/recipes.md#durable-work-outbox-and-customer-webhooks).
- [Batteries and feature reference](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-mail`](../keldstone-mail) — queued mail uses `SendMailJob`.
- [`keldstone-notify`](../keldstone-notify) — queued notification fan-out.
- [`keldstone-webhooks`](../keldstone-webhooks) — reliable customer webhook
  attempts on this queue.
- [`keldstone-sqlx`](../keldstone-sqlx) — pool/migration helpers for SQL backends.
- [`keldstone-clock`](../keldstone-clock) — deterministic test clocks.
