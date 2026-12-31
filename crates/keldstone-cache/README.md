# keldstone-cache

Typed asynchronous cache for Keldstone applications with TTL, exact tag and raw
prefix invalidation, stale-while-revalidate, stale-on-error fallback, per-key
singleflight, bounded stores, optional Redis storage, and opt-in Redis-backed
distributed singleflight.

The default build is an in-memory LRU store. The `redis` feature adds a
Redis-backed store that keeps explicit key and tag indexes so request paths
never need `KEYS` or `SCAN`, plus a separate distributed singleflight
coordinator.

## Quick start

```rust
use std::time::Duration;

use keldstone_cache::{Cache, CacheConfig, CacheError, SetOptions};

async fn example() -> Result<(), CacheError> {
    let cache = Cache::<String>::memory_with(
        CacheConfig::new(Duration::from_secs(30))
            .stale_while_revalidate(Duration::from_secs(10)),
    );

    cache.set("greeting", "hello".to_owned()).await?;
    cache
        .set_with(
            "user:1",
            "Ada".to_owned(),
            SetOptions::new(Duration::from_secs(60)).tag("user"),
        )
        .await?;

    let value = cache
        .get_or_load("user:2", &["user"], || async {
            // Replace with a database or service call.
            Ok("Grace".to_owned())
        })
        .await?;
    assert_eq!(value, "Grace");

    cache.invalidate_tag("user").await?;
    cache.invalidate_prefix("user:").await?;
    Ok(())
}
```

Values must implement `serde::Serialize + serde::de::DeserializeOwned + Clone +
Send + Sync + 'static`; the cache stores their JSON encoding. Use
`Cache::memory()` for the default configuration. Configure a deterministic
clock before sharing the cache:

```rust
use std::sync::Arc;

use keldstone_cache::Cache;
use keldstone_clock::ManualClock;

let cache = Cache::<String>::memory().with_clock(Arc::new(ManualClock::unix_epoch()));
```

## Semantics

- **Fresh vs stale.** `ttl` is the fresh lifetime. The following
  `stale_while_revalidate` window is the *stale window*; entries are discarded
  after it. `Cache::get` returns fresh values only.
- **`get_or_load`.** Fresh values return without a loader call. Missing, stale,
  or fully expired entries are loaded synchronously by one caller per key;
  concurrent callers share that loader execution. The first caller's TTL and
  tags are written.
- **Stale fallback.** If that loader fails while the previous value is still
  in the stale window, the previous value is returned when
  `serve_stale_on_error` is enabled (the default). Otherwise the loader error
  is returned. A zero stale window disables fallback.
- **Stale-while-revalidate.** `get_or_load_swr` returns a stale value
  immediately and schedules one background refresh per key. The refresh is
  coalesced with foreground loads and skipped if a load is already running, the
  loader limit is reached, or no Tokio runtime is available. Background
  failures leave the stale value usable until its stale window ends.
- **Singleflight.** Coalescing is per `Cache` handle and process. If a leader
  is dropped or panics, waiting callers receive a cancellation error instead
  of waiting forever. Callers that join an existing load do not consume loader
  permits. This default is unchanged; see [Distributed singleflight](#distributed-singleflight-redis-feature)
  for the opt-in cross-instance coordinator.
- **Bounds.** `max_entries` bounds the built-in stores. The memory store evicts
  least-recently-used entries; the Redis store evicts entries with the earliest
  stale deadline. `max_inflight_loaders` bounds concurrent loader executions
  across distinct keys. When the limit is reached, foreground loads fail with an
  overloaded error (or use stale fallback), and SWR refreshes are skipped.
- **Invalidation.** Tags are exact strings; prefixes are raw string prefixes and
  an empty prefix clears the namespace. Invalidation does not cancel or fence
  in-flight loads, so a load finishing after invalidation may repopulate a key.
- **Errors and corrupt data.** Errors have safe, bounded messages; built-in
  stores omit provider details. Store read errors propagate. An entry that
  cannot be decoded is deleted and treated as a miss. A failed write after a
  successful loader is ignored and the loaded value is still returned. Direct
  `set` calls return their errors.
- **Clock.** Freshness and stale deadlines use `keldstone_clock::Clock`, defaulting
  to `SystemClock`. The Redis store additionally uses native Redis expiry
  against real time, so pair it with `SystemClock`. Deadlines have millisecond
  resolution.

## Configuration

`CacheConfig::new(ttl)` starts with:

| Setting | Default | Builder |
| --- | --- | --- |
| TTL | 60 seconds | `CacheConfig::new(ttl)` / `.ttl(ttl)` |
| Stale window | disabled | `.stale_while_revalidate(window)` |
| Stale-on-error fallback | enabled | `.serve_stale_on_error(bool)` |
| Entry limit | 1024 | `.max_entries(n)` |
| In-flight loader limit | 64 | `.max_inflight_loaders(n)` |

`SetOptions::new(ttl).tag("user").tags(["v1"])` overrides the default TTL and
attaches exact tags for one write. Empty and duplicate tags are ignored.

## Redis feature

```toml
keldstone-cache = { version = "1.5.1", features = ["redis"] }
```

```rust
use std::sync::Arc;

use keldstone_cache::{Cache, CacheConfig, RedisCacheStore};

async fn example(url: &str) -> Result<Cache<String>, keldstone_cache::CacheError> {
    let store = RedisCacheStore::connect(url, 1024)
    .await?
    .prefix("my-app");
    Ok(Cache::<String>::with_store(
        Arc::new(store),
        CacheConfig::new(std::time::Duration::from_secs(30)),
    ))
}
```

Key layout under the configured namespace prefix (`keldstone:` by default):

- `{prefix}cache:value:{key}` stores the serialized record with a native Redis
  expiry at the stale deadline.
- `{prefix}cache:keys` is a sorted set of all live keys scored by their stale
  deadline and bounded by `max_entries`.
- `{prefix}cache:tag:{tag}` is a sorted set of keys carrying that exact tag,
  also scored by stale deadline.
- `{prefix}singleflight:fence`, `{prefix}singleflight:{key}:lock`, and
  `{prefix}singleflight:{key}:result` hold the opt-in distributed singleflight
  counter, leader lock, and token-stamped outcome when `RedisSingleflight` is
  used with the same prefix.

Tag invalidation reads only `cache:tag:{tag}`. Prefix invalidation runs one Lua
script over the explicit key index and filters members by the requested prefix.
No request path issues `KEYS`, `SCAN`, or `FLUSHDB`. Expired index members are
removed by score before invalidation, and index keys expire when their last
member does. Overwrites remove the key from its previous tag indexes. The write
script enforces `max_entries` across the shared prefix by evicting entries with
the earliest stale deadline.

Tradeoffs and requirements:

- Prefix invalidation is O(size of the explicit key index) inside a single Lua
  script. Partition very large namespaces by key prefix or tag to keep it
  bounded.
- The explicit key index is what makes prefix invalidation safe; the cost is
  extra Redis memory proportional to the number of live entries and tags.
- All instances sharing a prefix should use the same stale semantics and
  capacity. The entry limit is enforced by whichever write script runs; the
  lowest configured limit wins in practice.
- The store uses a single Redis connection manager and multi-key Lua scripts,
  so it targets a standalone Redis deployment. Redis Cluster slot layouts are
  not supported. Opt-in distributed singleflight is available through
  `RedisSingleflight` (see below), but distributed invalidation fencing is still
  not provided.
- Redis native expiry and index deadlines are compared with the system clock;
  use the default `SystemClock` rather than a manual clock with this backend.

## Distributed singleflight (Redis feature)

`Cache` coalescing is process-local. For multiple application instances that
share one standalone Redis database, enable the opt-in `RedisSingleflight`
coordination API. It does not change any existing `Cache` default.

```rust
use std::sync::Arc;
use std::time::Duration;

use keldstone_cache::{
    Cache, CacheConfig, RedisCacheStore, RedisSingleflight, RedisSingleflightConfig,
};

async fn example(url: &str) -> Result<Cache<String>, keldstone_cache::CacheError> {
    let prefix = "my-app";
    let store = RedisCacheStore::connect(url, 1024).await?.prefix(prefix);
    let cache = Cache::<String>::with_store(
        Arc::new(store),
        CacheConfig::new(Duration::from_secs(30)),
    );
    let singleflight = RedisSingleflight::connect(
        url,
        RedisSingleflightConfig::new(Duration::from_secs(15)),
    )
    .await?
    .prefix(prefix);

    let value = cache
        .get_or_load_distributed(&singleflight, "invoice:42", &["invoices"], || async {
            // Runs on one leader across cooperating instances.
            Ok("loaded".to_owned())
        })
        .await?;
    Ok(cache)
}
```

Two APIs are provided:

- `RedisSingleflight::get_or_load(key, loader)` is a fenced fill primitive: one
  leader runs the loader and publishes a token-stamped JSON value or error;
  followers wait for that result. It returns the value and does not write a
  `Cache`.
- `Cache::get_or_load_distributed` / `get_or_load_distributed_with` compose the
  coordinator with a Redis-backed cache. The leader writes the cache entry
  before publishing the result, under an atomic lease-token check; followers
  return the committed value without writing the cache. Fresh cache entries
  return normally without touching the coordinator. Stale entries and
  stale-on-error fallback follow the existing `Cache` policy.

For explicit control, `RedisSingleflight::try_acquire(key)` returns a
`SingleflightLease`. It exposes `fencing_token()`, `renew(ttl)`, `complete(&T)`,
`fail(&error)`, and `release()`. Manual leases do not start a heartbeat; renew
them while working. `get_or_load` starts a heartbeat automatically.

### Configuration

`RedisSingleflightConfig::new(lease_ttl)` starts with:

| Setting | Default | Builder | Meaning |
| --- | --- | --- | --- |
| Lease TTL | 15 seconds | `.lease_ttl(ttl)` | Leader lock expiry and crash-recovery bound |
| Follower wait | 30 seconds | `.wait_timeout(timeout)` | Maximum time a follower waits |
| Poll interval | 25 milliseconds | `.poll_interval(interval)` | Minimum delay between follower snapshots |
| Result TTL | 60 seconds | `.result_ttl(ttl)` | Retention of committed results and errors |

All durations are clamped to at least one millisecond. Keep `wait_timeout`
longer than `lease_ttl` if followers should be able to take over from a crashed
leader, and `result_ttl` longer than `wait_timeout` so slow followers can read
the committed result.

### Guarantees

- **One current leader per key.** Acquisition is one Lua script that checks the
  lock, increments the prefix-scoped fencing counter, and sets the lock with a
  TTL. Tests run concurrent acquisitions from separate clients and observe
  exactly one winner.
- **Lease renewal and crash recovery.** `get_or_load` renews its lease every
  third of `lease_ttl` while the loader runs. A slow loader that outlives the
  configured TTL keeps its lease while the heartbeat runs. If the process
  dies, the lease expires after `lease_ttl`.
- **Fenced publication.** Commit, renew, release, and the guarded cache write
  compare the fencing token first. A leader that lost its lease cannot publish
  a result, extend a newer lease, remove a newer lock, or overwrite a newer
  cache value. The cache write checks the lease token and updates the value and
  indexes in one Lua script.
- **Bounded follower waits.** Followers snapshot the lock and result with one
  `MGET`, accept only a result from the generation they joined (`result token
  >= observed lock token`), sleep at least `poll_interval` between checks, and
  return `CacheError::timed_out()` at `wait_timeout`. They never spin without
  yielding.
- **Leader failure, release, and cancellation.** A loader error is published
  to followers that joined that generation when Redis is reachable. Explicit
  release is token-checked. Dropping a lease makes a best-effort token-checked
  release and always leaves expiry as the recovery path. A cancelled leader
  releases promptly when its runtime can run the release command; otherwise the
  TTL applies.
- **Per-key isolation.** Locks and results are separate per key; holding one
  key does not block another. The fencing counter is shared only to make tokens
  unique and monotonic.
- **Result retention.** Committed results and errors are stored with
  `result_ttl` and expire. Tests check the result key TTL and expiry.
- **Fail closed.** Redis errors are returned as bounded `CacheError::backend`
  errors. `get_or_load_distributed` rejects stores that are not
  `RedisCacheStore` before running a loader.

### Limitations

- **Not a general-purpose lock.** The lease coordinates cache fills only. It is
  not reentrant, fair, or a blocking mutex, and it does not make side-effecting
  loaders exactly-once.
- **Side effects and expiry.** The lease fences publication, not execution. If
  the heartbeat stops (for example, the process is paused or Redis is
  unreachable), the lease expires while the loader may still be running.
  Loaders should be idempotent or free of external side effects; a stale
  leader's value is rejected on commit.
- **Standalone Redis only.** The Lua scripts address keys outside one hash
  slot, so Redis Cluster is unsupported. Use one durable Redis primary with a
  policy that does not evict the `singleflight:fence` counter. Deleting or
  resetting that counter can reuse fencing tokens; asynchronous failover can
  lose lock or result updates. Fencing guarantees depend on the durability of
  this Redis state.
- **Shared database for cached fills.** `get_or_load_distributed` requires its
  `Cache` to use a `RedisCacheStore` pointing at the same Redis database (and
  connection visibility) as the `RedisSingleflight`. If the guarded write
  cannot see the lock, it fails closed with a lease error. Different cache
  prefixes are fine because the lock key name is passed to the write script.
- **Follower wait is bounded, loader time is not.** `wait_timeout` bounds
  waiting for another leader. The loader itself runs in the caller's future and
  has no built-in timeout; wrap it in `tokio::time::timeout` when needed. A
  follower that times out may retry later.
- **Failure windows.** If a leader writes the guarded cache entry and then
  cannot publish the result (for example, Redis disconnects between the two
  scripts), the caller can see an error while the cache already holds the new
  value. A retry can read that fresh entry; followers may run the loader again
  after the lease expires.
- **No distributed invalidation fencing.** Tag and prefix invalidation still do
  not cancel or fence in-flight loads. A load that finishes after an
  invalidation can repopulate a key, including through
  `get_or_load_distributed`.
- **No exact-once or cross-key transactions.** Different keys may be filled
  concurrently. There is no distributed lock over multiple keys, no cache
  warming, and no write-through.

## Tests

```sh
cargo test -p keldstone-cache
cargo test -p keldstone-cache --features redis
cargo clippy -p keldstone-cache --all-targets --features redis -- -D warnings
```

The Redis integration tests are env-gated and skip when `KELDSTONE_REDIS_URL` is
unset:

```sh
KELDSTONE_REDIS_URL=redis://127.0.0.1:6379/ \
  cargo test -p keldstone-cache --features redis --test redis
```

The env-gated tests cover distributed singleflight leader election, follower
wait bounds, lease renewal and expiry, stale-token commit/renew/release
rejection, cancellation release, loader-error propagation, per-key isolation,
guarded cache writes, stale fallback, and result TTL expiry. Non-Redis default
tests remain network-free.

## Non-goals

- HTTP response caching lives in Keldstone's response-cache middleware, not here.
- No Node/JS cache adapter.
- No value encryption, compression, or pluggable serialization; values are
  JSON and applications must protect sensitive data at the Redis deployment
  boundary.
- No general-purpose distributed lock beyond the Redis cache-fill lease, no
  Redis Cluster support, no distributed invalidation fencing, and no cache
  warming, write-through, or cross-key transaction semantics.
- Tags are flat exact labels, not globs or hierarchical scopes.
