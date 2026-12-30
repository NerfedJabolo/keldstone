# keldstone-cache

Typed asynchronous cache for Keldstone applications with TTL, exact tag and raw
prefix invalidation, stale-while-revalidate, stale-on-error fallback, per-key
singleflight, bounded stores, and optional Redis storage.

The default build is an in-memory LRU store. The `redis` feature adds a
Redis-backed store that keeps explicit key and tag indexes so request paths
never need `KEYS` or `SCAN`.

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
  permits. This is not a distributed lock.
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
keldstone-cache = { version = "1.0.1", features = ["redis"] }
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
  not supported. Distributed singleflight and distributed invalidation fencing
  are not provided.
- Redis native expiry and index deadlines are compared with the system clock;
  use the default `SystemClock` rather than a manual clock with this backend.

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

## Non-goals

- HTTP response caching lives in Keldstone's response-cache middleware, not here.
- No Node/JS cache adapter.
- No value encryption, compression, or pluggable serialization; values are
  JSON and applications must protect sensitive data at the Redis deployment
  boundary.
- No distributed lock, cross-process singleflight, cache warming, write-through,
  or cross-key transaction semantics.
- Tags are flat exact labels, not globs or hierarchical scopes.
