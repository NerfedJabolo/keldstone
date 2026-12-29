# ADR 0039: Cross-node pub/sub and presence

- Status: Accepted (Wave C complete)
- Date: 2026-12-27
- Scope: Wave C of the post-1.0 application capability expansion

## Decisions

1. Pub/sub is ephemeral and at-most-once. It is not a durable message log,
   outbox, or replacement for `keldstone-jobs`; application storage remains the
   source of truth for durable work.
2. The local broker is single-process with bounded per-subscriber queues.
   Slow or closed subscribers are removed rather than allowing unbounded
   memory growth.
3. The Redis feature provides cross-node broadcast through Redis Pub/Sub with
   a prefix, bounded local queues, and a dedicated connection per subscription.
   The PostgreSQL feature provides cross-node broadcast through LISTEN/NOTIFY
   with bounded payloads, base64 framing, and a dedicated listener per
   subscription. Both backends attempt reconnect with bounded exponential
   backoff and expose `SubscriptionStatus::{Connected,Degraded,Closed}` through
   `Subscription::status`/`status_receiver`; the Redis reconnect path is
   integration-tested by killing pub/sub clients.
4. Presence state is server-side with TTL entries, connection ids, join/leave
   diffs, and drop guards. `Presence` is local; Redis-backed `RedisPresence`
   provides multi-node presence with shared TTL entries and diff broadcast.
   PostgreSQL-backed `PostgresPresence` provides the same contract through a
   shared table and LISTEN/NOTIFY diffs.
5. Optional `bridge-sse` and `bridge-ws` features expose `PubSub::sse(topic)`
   and `websocket_bridge(..., authorize)` helpers. The WebSocket bridge requires
   an explicit authorizer callback before upgrading; the SSE response is
   mounted behind normal application layers/guards. No open subscription
   protocol is enabled by default.

## Current implementation

- `keldstone-pubsub` local broker, bounded `Subscription`, Redis Pub/Sub driver,
  PostgreSQL LISTEN/NOTIFY driver, local `Presence` with TTL/diffs/guards, and
  local/Redis/Postgres tests; optional SSE and WebSocket bridges with SSE
  bridge test coverage.
- `RedisPresence`: multi-node Redis hash entries with TTL cleanup, join/leave
  diffs through pub/sub, explicit `untrack`, best-effort drop cleanup, and a
  two-instance Redis test.
- `PostgresPresence`: multi-node SQL table entries with lazy TTL cleanup,
  join/leave diffs through LISTEN/NOTIFY, explicit `untrack`, drop cleanup, and
  a two-instance PostgreSQL test.
