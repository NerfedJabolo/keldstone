# keldstone-jobs

Durable background jobs and scheduling for Keldstone: typed serializable jobs,
worker loops with leases and heartbeats, retries/backoff, delayed and unique
jobs, admin inspection/retry/cancel/purge, cron scheduling, and a transactional
outbox built on the same queue.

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
  `JobClient::postgres`/`mysql`.
- **Redis:** `JobClient::redis(url).await?` or `redis_with_prefix`. Enqueueing
  is atomic per Redis operation but is not coordinated with SQL transactions;
  use the SQL transaction helpers when application data must commit with the
  job.
- **In-memory:** single-process only; jobs are lost when the process exits.
- Applications own pools, Redis URLs, credentials, and migrations. SQL backends
  use the existing SQLx 0.9 family; apply the jobs schema through your normal
  migration process rather than relying on startup ad hoc DDL.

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

## Scheduling, outbox, and admin

- `Scheduler::new(client)` registers typed cron jobs. Cron expressions are UTC;
  each slot uses a unique key so workers do not duplicate a slot. Missed slots
  are not caught up after downtime.
- With `outbox`, enqueue `OutboxEvent` inside the same SQL transaction as the
  business write using `enqueue_sqlite_transaction`,
  `enqueue_postgres_transaction`, or `enqueue_mysql_transaction`. Register
  topic handlers with `OutboxRegistry::register` and mount the registry on a
  worker with `OutboxRegistry::mount`.
- `JobClient` exposes `get`, `list`, `retry`, `cancel`, and `purge` for admin
  tooling. The `keldstone` CLI's `jobs` command delegates to a project
  `src/bin/jobs.rs` binary.
- Workers stop claiming when their shutdown future resolves and drain in-flight
  jobs. A `WorkerHandle` from `spawn_until` does not stop its worker when
  dropped; call `shutdown` during application shutdown.

## Guarantees and limits

- Delivery is **at-least-once**. Handlers must be idempotent and may see a
  duplicate after a retry, lease expiry, or crash. There is no exactly-once
  execution, workflow engine, or distributed transaction across SQL and Redis.
- Wakeups are best-effort hints and do not change delivery guarantees:
  workers still claim atomically from the backend and poll periodically. See
  [Worker wakeups](#worker-wakeups).
- Handlers run with bounded concurrency and should be panic-free and
  idempotent. Retries use exponential backoff. `JobOptions` controls queue,
  priority, delay, attempts, backoff, timeout, unique keys, and terminal-record
  retention; jobs default to a 64 KiB serialized payload limit (override with
  `JobClient::with_max_payload_bytes`).
- Unique keys deduplicate active jobs and can bound the deduplication lifetime
  with `unique_for`; they are not a general exactly-once mechanism.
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
