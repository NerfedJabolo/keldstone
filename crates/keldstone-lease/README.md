# keldstone-lease

Fenced distributed leases for Keldstone: try-acquire, renew, release, expiry, and
monotonically increasing fencing tokens over an optional PostgreSQL or Redis
store, plus a bounded in-memory backend for deterministic tests.

This crate is a coordination primitive. It is not a workflow engine, scheduler,
queue, or exactly-once delivery mechanism, and it does not make side effects
idempotent. A lease tells one holder that it is allowed to act for now. Fencing
tells the protected resource which holder is newest.

## Quick start

```rust
use std::time::Duration;
use keldstone_lease::LeaseManager;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manager = LeaseManager::memory();
    let Some(mut lease) = manager
        .try_acquire("billing:run:2026-12-28", Duration::from_secs(30))
        .await?
    else {
        return Ok(()); // another holder is active
    };

    let fence = lease.fencing_token();
    // Perform the exclusive work and pass `fence` to fenced resources.
    // Stop and discard work if renewal returns `false`.
    if !lease.renew(Duration::from_secs(30)).await? {
        return Ok(());
    }

    lease.release().await?;
    Ok(())
}
```

`Lease` is `Clone`, and its debug output omits the private owner credential.
Releasing consumes the handle; clones remain stale handles and cannot renew or
release a newer holder's lease.

## Public API

- `LeaseManager`: `try_acquire(name, ttl)`, `inspect(name)`, plus `memory()`,
  `memory_with_clock(clock)`, `postgres(url)`, `postgres_with_namespace(url,
  namespace)`, `redis(url)`, and `redis_with_prefix(url, prefix)` constructors
  under the corresponding features.
- `Lease`: `name()`, `fencing_token()`, `expires_at()`, `is_expired_at(now)`,
  `remaining_at(now)`, `is_current()`, `renew(ttl)`, and `release()`.
- `LeaseBackend`: the low-level storage trait (`try_acquire`, `renew`,
  `release`, `inspect`) for custom stores. Applications normally use
  `LeaseManager`.
- `LeaseStatus`: the current fencing token and reported expiry returned by
  acquisition, renewal, and inspection.
- `LeaseError` / `LeaseResult`: safe, bounded errors. Error text never includes
  lease names, owner credentials, URLs, or raw driver messages.

Lease names are 1 to 200 printable ASCII bytes without braces or whitespace.
Namespaces/prefixes are 1 to 64 bytes (trailing colons are stripped). TTLs are
1 millisecond to 24 hours. The owner credential is generated internally from a
UUID v4 and is never exposed by the high-level API.

## Fencing semantics

- A successful acquisition returns a fencing token strictly greater than any
  token previously issued for that name by the backend.
- Renewal extends the same holder and keeps the same fencing token.
- Releasing or letting a lease expire and acquiring it again rotates ownership
  and returns a higher token. Tokens are opaque, monotonic, and may have gaps;
  compare them, do not increment or assume contiguity.
- Renewal and release require the current fencing token and the private owner
  credential. Expired, released, or replaced handles receive `false` from
  `renew`/`release`; stale owners cannot extend or clear a newer lease.
- `is_current()` asks the backend whether the handle's token is still active
  without extending the lease. It returns `false` after expiry, release, or
  replacement. The check is advisory: ownership can be lost immediately
  afterwards, so protected resources must still compare the fencing token in
  the same transaction as each write. Backend errors are returned as errors and
  never treated as ownership.
- A stale holder must never write to a protected resource without checking the
  fence. The resource has to record the highest accepted token and reject
  lower-token writes, for example by storing a `fencing_token` column and
  updating only while the stored token is lower than the incoming token.
- Renewal failure means ownership was lost. Stop work and do not commit new
  side effects. A lease expiry does not stop in-flight work by itself.

The private owner credential is separate from the fencing token. A fencing
token may be shared with downstream systems; the owner credential cannot
renew or release the lease by itself, and a leaked fencing token alone cannot
extend or release it either. Both are stored in the backend, so restrict access
to the backend store.

Every backend fails closed: acquisition, renewal, release, and inspection
return a `LeaseError::Backend` error when ownership or backend state cannot be
verified. No operation reports success or ownership by default after a failed
check or lost connection.

## Backends and features

| Feature | Backend | Storage | Expiry authority |
| --- | --- | --- | --- |
| `memory` (default) | `MemoryLeaseBackend` | Process-local hash map | Injected `keldstone_clock::Clock` |
| `redis` | `RedisLeaseBackend` | Redis keys plus persistent fence counter | Redis server TTL |
| `postgres` | `PostgresLeaseBackend` | `keldstone_leases` table plus sequence | PostgreSQL `clock_timestamp()` |

### Memory (default)

`LeaseManager::memory()` uses the system clock. Use
`MemoryLeaseBackend::with_clock(clock)` or `LeaseManager::memory_with_clock`
with `keldstone_clock::ManualClock` for deterministic expiry tests. The backend
is bounded: by default it holds at most 1,024 active leases, configurable to
1 to 65,536 with `MemoryLeaseBackend::capacity`. Active entries are never
evicted; when full, new acquisitions fail with `LeaseError::Capacity`. Expired
entries are reclaimed lazily.

The memory backend is not shared between processes and loses all leases,
fencing history, and capacity state on restart. It is intended for tests and
single-process coordination only.

### Redis

Keys are namespaced under `<prefix>:{leases}:`. A lease key holds
`<fencing_token>:<owner>` and is created by a Lua script that checks
availability, increments the prefix-scoped fencing counter, and performs
`SET key value NX PX <ttl>`. Renewal and release compare the full held value and
then `PEXPIRE` or `DEL` inside Lua scripts. A stale value is never overwritten
by release. The `{leases}` hash tag keeps the lease key and fence key in the
same Redis Cluster slot.

Operational caveats:

- Use a single durable primary. Redis replication is asynchronous, so a
  failover can lose the lease key, TTL extension, or fencing counter update.
  If tokens can reset or be duplicated after failover, fencing guarantees no
  longer hold. Enable persistence and monitor replication/failover behavior
  for deployments that rely on fencing across failures.
- The fencing counter key has no TTL. Do not delete it; deleting it resets
  tokens to a lower value. Avoid `maxmemory` policies that evict arbitrary
  keys: use `noeviction` or size the deployment so lease and fence keys are
  never evicted.
- Redis TTL is authoritative for expiry. The `expires_at` reported by the
  crate is a client wall-clock estimate based on the TTL returned at
  acquisition, renewal, or inspection, so it can differ slightly from server
  time.
- The `connect` helpers use a default `ConnectionManager` without
  dependency-level TLS features. Use `RedisLeaseBackend::from_connection` with
  an application-owned connection manager when you need TLS or custom Redis
  client options.
- Keys created for a prefix are bounded in name length but the number of
  distinct lease names is application-controlled. Use bounded, stable lease
  names rather than unbounded request-derived identifiers.

### PostgreSQL

This backend uses a lease table rather than PostgreSQL session advisory locks.
Advisory locks are tied to one database session: holding one across a lease
would pin a pooled connection for the lease lifetime, and connection loss would
release it immediately. The table stores one row per active lease and uses
short-lived pool queries, so lease lifetime is independent of connection
lifetime and fencing state survives reconnects. The trade-off is that an
abrupt process crash does not release the row immediately; the lease remains
occupied until expiry. Call `Lease::release` during graceful shutdown.

Schema objects:

- `keldstone_leases(namespace, name, owner, fencing_token, expires_at)` with a
  `(namespace, name)` primary key.
- `keldstone_lease_token_seq`, the durable fencing-token sequence. The sequence
  is shared by all namespaces and tokens may have gaps. Do not drop or reset it
  while downstream resources may still recognize old tokens.

`PostgresLeaseBackend::connect` and `connect_with_namespace` connect with a
four-connection pool and create the sequence and table when missing. Roles
without `CREATE` privileges should apply `POSTGRES_LEASE_SEQUENCE_SQL` and
`POSTGRES_LEASE_TABLE_SQL` from a migration, then use
`PostgresLeaseBackend::new(pool)` or `with_namespace(pool, namespace)`; those
constructors do not run DDL. Use an application-owned pool when you need SQLx
TLS, custom pool sizing, or a non-default search path.

The `connect` helpers do not enable SQLx TLS features themselves. Expiry uses
`clock_timestamp()` on the database server, so lease validity does not depend
on client clocks. The `expires_at` returned to callers is converted from the
server's Unix milliseconds. Use the primary database for lease operations;
read replicas can be stale and must not be used for renewal or release.

Released leases delete their row. Rows for leases that expired without an
explicit release remain until they are re-acquired (which reuses the row and
assigns a new token) or removed by
`PostgresLeaseBackend::purge_expired`. Purging expired rows is safe for fencing
because tokens come from the sequence, not from the row. Do not delete active
rows.

## Operational guidance

- Choose a TTL longer than the expected unit of work plus normal scheduling
  jitter. Renew at roughly one third of the TTL, and treat `renew == false` as
  immediate loss of ownership. Shorter TTLs improve crash recovery; very short
  TTLs risk expiry during slow work.
- Treat `release` as best-effort cleanup. A crash, network partition, or failed
  release is handled by expiry, not by immediate lock release.
- Fence every write to shared state that the lease is supposed to protect.
  Keep the resource's accepted-token check in the same transaction as the
  write when possible. Use idempotency or unique constraints for retried work;
  a lease does not provide exactly-once execution.
- Monitor `renew` returning `false`, backend failures, lease table growth, and
  Redis persistence/failover state. `LeaseManager::inspect` exposes the current
  token and reported expiry for diagnostics; treat it as advisory.
- Use separate namespaces/prefixes for separate applications or tenants that
  share a store. Names and namespaces are bounded, but the number of names is
  not. Keep the key format stable across deployments and avoid logging lease
  names if they can contain tenant or request identifiers.
- Errors are intentionally opaque and safe to log. `Lease` debug output omits
  the owner credential. Do not add custom instrumentation that logs owner
  values, raw lease keys, backend URLs, or connection strings.
- Use TLS or private networking for remote stores. Restrict Redis and
  PostgreSQL credentials so untrusted workloads cannot read or mutate lease
  keys/rows.

## Limitations

- No background renewal task, callbacks, scheduling, workflow state, queueing,
  or automatic retry. The application owns the holder's lifecycle.
- No exactly-once guarantee, no transactional coupling to application writes,
  and no automatic enforcement of fencing by downstream resources.
- No cross-client clock synchronization guarantee. Memory expiry uses the
  supplied clock; PostgreSQL uses server time; Redis uses server TTL. The
  reported `expires_at` for Redis is an estimate.
- Token monotonicity depends on the durability of the backend's fencing state.
  Resetting the Redis fence key, dropping/resetting the PostgreSQL sequence,
  restoring an old database snapshot, or failing over to a stale replica can
  violate it.
- The memory backend is process-local and loses state on restart.
- The `connect` helpers do not configure TLS; use the application-owned
  connection/pool constructors for TLS deployments.
- Redis uses one fencing counter and one cluster slot per prefix. This is
  simple and bounded but concentrates lease coordination into that slot.
- No built-in auditing, metrics, tracing, or retry/backoff policy. The crate
  never logs secrets, and errors contain only static operation labels.

## Validation

```sh
cargo test -p keldstone-lease
cargo test -p keldstone-lease --features postgres,redis
cargo clippy -p keldstone-lease --all-targets -- -D warnings
cargo clippy -p keldstone-lease --all-targets --features postgres,redis -- -D warnings
cargo check -p keldstone-lease --no-default-features
cargo doc -p keldstone-lease --no-deps
```

Live PostgreSQL and Redis lifecycle tests are env-gated and skipped offline.
Set `KELDSTONE_TEST_POSTGRES_URL` and/or `KELDSTONE_REDIS_URL` to run them. They
use unique namespaces/prefixes per test process and clean up through release,
expiry, and `purge_expired`. The live tests also cover concurrent acquisition
from separate tasks, wrong-owner/stale-token renewal and release rejection, and
token rotation after release or replacement. Memory tests cover the same
fencing checks deterministically, including `is_current()` expiry and
replacement behavior.
