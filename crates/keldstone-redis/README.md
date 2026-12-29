# keldstone-redis

Official Redis-backed stores for Keldstone sessions, rate limiting, idempotency,
and response caching. Each store uses one
`redis::aio::ConnectionManager`; servers are standalone Redis deployments.

The crate is opt-in. Its default features enable session and rate-limit
stores; idempotency and response-cache stores are opt-in.

## Cargo features

| Feature | Store / facade capability |
| --- | --- |
| `sessions` (default) | `RedisSessionStore`; enables `keldstone/sessions`. |
| `rate-limit` (default) | `RedisRateLimitStore`; enables `keldstone/rate-limit`. |
| `idempotency` | `RedisIdempotencyStore`; enables `keldstone/idempotency`. |
| `response-cache` | `RedisResponseCacheStore`; enables `keldstone/response-cache`. |

Disable defaults when only one store is needed:

```toml
keldstone-redis = { version = "1.0.0", default-features = false, features = ["idempotency"] }
```

## Quick start

```rust
use std::time::Duration;

use keldstone::sessions::{Key, Sessions};
use keldstone::RateLimit;
use keldstone_redis::{RedisRateLimitStore, RedisSessionStore};

let session_store = RedisSessionStore::connect("redis://127.0.0.1:6379")
    .await?
    .prefix("my-app");
let sessions = Sessions::new(session_store, Key::from(&[7u8; 64]));

let rate_store = RedisRateLimitStore::connect("redis://127.0.0.1:6379")
    .await?
    .prefix("my-app");
let limiter = RateLimit::new(100, Duration::from_secs(60)).with_store(rate_store);
```

Use a secret, application-managed session signing key in production; the
literal above is an example. The other stores follow the same pattern:
`RedisIdempotencyStore::connect(...)` and
`RedisResponseCacheStore::connect(...)`. Every store also has `new(connection)`
to wrap an existing `redis::aio::ConnectionManager`.

## Key layout

The default namespace prefix is `keldstone:`. `.prefix("my-app")` is normalized
to `my-app:`. Keys are:

| Store | Keys |
| --- | --- |
| Sessions | `{prefix}session:{id}` |
| Fixed-window rate limits | `{prefix}ratelimit:{key}` |
| Sliding-window counters | `{prefix}ratelimit:sliding:{key}` |
| Token buckets | `{prefix}ratelimit:token:{key}` |
| Idempotency | `{prefix}idempotency:{key}` |
| Response cache | `{prefix}response-cache:{key}` |

All live instances must use the same prefix and semantics to share state.

## Semantics

- **Sessions:** session records are JSON with an absolute expiry and a native
  Redis `PX` lifetime. The Keldstone session cookie stays framework-managed;
  the store is shared across instances that use the same session signing key.
  Store failures surface through the session middleware as safe server errors.
- **Rate limits:** fixed-window increments use one atomic Lua script; the store
  also implements sliding-window-counter and token-bucket algorithms for
  `decide_with`. Rate-limit I/O failures fail open in the middleware;
  unsupported custom-store algorithms return a safe 500. Redis implements all
  three algorithms.
- **Idempotency:** claim/complete/abort transitions are atomic Lua operations
  with in-progress leases. Store failures return a safe 503 from the
  idempotency middleware. The middleware still owns request eligibility and
  buffered-response limits; streaming and oversized responses are outside its
  replay contract.
- **Response cache:** responses are stored as JSON snapshots of status,
  headers, and base64 body with a TTL. They are uncompressed and not encrypted.
  Invalid or expired cached values are treated as misses.
- **Multi-instance:** this is a shared store, not a coordination service.
  Redis Cluster and Sentinel discovery are not included; each store targets a
  standalone Redis deployment through a single connection manager. Do not mix
  different prefix/capacity policies across replicas.
- **Clocks:** session and response-cache stores compare stored absolute expiry
  times with the host clock in addition to Redis expiry. Keep node clocks
  synchronized. Rate-limit Lua scripts use Redis server time where the
  algorithm requires it.
- **Sensitive data:** values are not encrypted by these stores. Protect the
  Redis deployment (network access, authentication, TLS), avoid putting raw
  secrets in cached bodies, and never log store URLs or credentials.

## Validation

```sh
cargo test -p keldstone-redis --all-features
KELDSTONE_REDIS_URL=redis://127.0.0.1:6379/ \
  cargo test -p keldstone-redis --all-features
```

The live tests skip their integration assertions when the environment variable
is unset.

## Documentation

- [Redis stores](../../docs/integrations.md#redis-stores) and
  [limitations and non-goals](../../docs/limitations.md).
- [Batteries and feature reference](../../docs/batteries.md).
- [Rust framework guide](../../docs/framework.md) for sessions, rate limits,
  idempotency, and response caching.
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-auth-session`](../keldstone-auth-session) — account sessions and
  cookies that can use `RedisSessionStore`.
- [`keldstone-auth-sqlx`](../keldstone-auth-sqlx) — fixed-schema SQL alternatives.
- [`keldstone-cache`](../keldstone-cache) — typed application cache, not the
  response-cache middleware.
- [`keldstone`](../keldstone) — store traits and middleware.
