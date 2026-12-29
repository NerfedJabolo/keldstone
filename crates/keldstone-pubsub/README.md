# keldstone-pubsub

Ephemeral pub/sub and presence for Keldstone applications: a single-process local
broker, cross-node Redis Pub/Sub, PostgreSQL LISTEN/NOTIFY, local Redis and
PostgreSQL presence, and optional SSE/WebSocket bridges.

Fan-out is at-most-once and intentionally has no durable message log. Use
`keldstone-jobs` or application storage for work that must survive a disconnect,
restart, or missed subscription.

## Cargo features

| Feature | Adds |
| --- | --- |
| `local` (default) | `PubSub::local`, a single-process broker. |
| `presence` (default) | `Presence`, `PresenceMember`, and join/leave diffs. |
| `redis` | Redis Pub/Sub backends for `PubSub`. |
| `postgres` | PostgreSQL LISTEN/NOTIFY backend for `PubSub`. |
| `presence-redis` | Shared `RedisPresence`; enables `presence` and `redis`. |
| `presence-postgres` | Shared `PostgresPresence`; enables `presence` and `postgres`. |
| `bridge-sse` | `PubSub::sse`/`sse_from_subscription`; enables the facade `sse` feature. |
| `bridge-ws` | `websocket_bridge`; enables the facade `websocket-http2` feature. |

## Quick start

```rust
use keldstone_pubsub::PubSub;

async fn example() -> Result<(), keldstone_pubsub::PubSubError> {
    let pubsub = PubSub::local();
    let mut subscription = pubsub.subscribe("room").await?;

    pubsub.publish("room", "hello").await?;
    if let Some(message) = subscription.recv().await {
        assert_eq!(message.topic, "room");
    }
    Ok(())
}
```

Messages carry `topic` and raw `Bytes`; serialize payloads at the application
boundary. `Subscription::recv` returns `None` when the broker closes.
`Subscription::status()` and `status_receiver()` report `Connected`,
`Degraded`, and `Closed` for reconnecting backends.

## Backends and presence

- `PubSub::local()` is in-process and single-node. Each topic has bounded
  subscriber queues (256 messages by default, 10,000 subscribers), and slow
  subscribers are dropped instead of growing memory.
- `PubSub::redis(url).await` and `PubSub::redis_with_prefix(url, prefix,
  capacity).await` broadcast through Redis Pub/Sub across processes.
- `PubSub::postgres(url, prefix).await` broadcasts through PostgreSQL
  LISTEN/NOTIFY.
- `Presence::local()` tracks TTL metadata and join/leave diffs in process.
  `Presence::track(topic, key, json)` returns a guard; dropping it or calling
  `untrack` publishes a leave. `list` and `subscribe` expose current members
  and diffs.
- `RedisPresence::connect(url, prefix, ttl)` and
  `PostgresPresence::connect(url, prefix, ttl)` put presence entries and diffs
  in shared storage for multi-node use. Entries expire lazily on `list`/`track`
  and are refreshed by re-tracking. `PostgresPresence` ensures its presence
  table exists; the rest of the schema remains application-owned.
- With `bridge-sse`, `PubSub::sse(topic)` converts a subscription into an SSE
  response. With `bridge-ws`, `websocket_bridge(pubsub, topic, request,
  authorize)` upgrades a raw request. The WebSocket bridge always requires an
  explicit authorizer callback; the SSE response should sit behind your normal
  application guards. Neither bridge authenticates requests itself.

## Guarantees and limits

- Delivery is **ephemeral and at-most-once**. There is no durable log,
  acknowledgement, replay, or exactly-once delivery. Messages published before
  subscription, while a subscriber is offline, or when a queue is full are
  lost. Use `keldstone-jobs` for durable work.
- Redis Pub/Sub and PostgreSQL LISTEN/NOTIFY are process-to-process broadcast
  transports, not queues. Redis and PostgreSQL subscriptions reconnect with
  backoff and expose degraded/closed status, but messages missed during
  reconnect are not recovered.
- Subscriber queues are bounded; slow or closed subscribers are removed rather
  than applying backpressure. Presence TTL cleanup is lazy, so a stale entry
  may remain visible until a list/track operation or its TTL path runs. Shared
  presence guards publish their leave best-effort on drop; call `untrack` for
  deterministic cleanup.
- The local broker and local presence tracker are single-process only. Shared
  stores use Redis/PostgreSQL connections and expose errors as short
  `PubSubError` messages; protect those endpoints and never log payloads or
  credentials.
- Message payloads are untyped bytes and are not encrypted or authenticated by
  this crate. Application authorization and serialization are required.
- Bridge output uses text over SSE/WebSocket; choose payload encoding
  accordingly. WebSocket acceptance requires the facade's WebSocket support.

## Documentation

- [Pub/sub and presence](../../docs/integrations.md#pubsub-and-presence).
- [Batteries and feature reference](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- [Rust framework guide](../../docs/framework.md) for SSE and WebSocket
  routes/guards.
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-jobs`](../keldstone-jobs) — durable work with retries and outbox.
- [`keldstone-redis`](../keldstone-redis) — Redis-backed sessions, limits,
  idempotency, and response cache (separate from Pub/Sub).
- [`keldstone`](../keldstone) — SSE/WebSocket features and application guards.
