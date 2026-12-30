# Deployment examples

Companion guides: [compatibility and feature matrix](compatibility.md),
[security and operations checklist](security.md), and [provider and backend
recipes](providers.md).

## Build a release binary

```sh
cargo build --release
KELDSTONE_ADDR=0.0.0.0:3000 ./target/release/my-api
```

Use individual features when the full `batteries` surface is not needed:

```toml
keldstone = { version = "1.1.0", features = ["tls", "http2", "security", "health", "metrics"] }
```

## Container image

The `keldstone new` starters include a multi-stage Dockerfile:

```dockerfile
FROM rust:1 AS build
WORKDIR /app
COPY . .
RUN cargo build --release

FROM debian:bookworm-slim
COPY --from=build /app/target/release/my-api /usr/local/bin/app
ENV KELDSTONE_ADDR=0.0.0.0:3000
EXPOSE 3000
CMD ["app"]
```

For a hardened image, create a non-root user and copy only runtime assets
(the web starter needs `public/`). Add `--locked` when committing
`Cargo.lock`, and pin the Rust base image tag for reproducible builds.

```dockerfile
FROM debian:bookworm-slim
RUN useradd --system --uid 10001 app
COPY --from=build /app/target/release/my-api /usr/local/bin/app
USER 10001:10001
ENV KELDSTONE_ADDR=0.0.0.0:3000
EXPOSE 3000
CMD ["app"]
```

Do not bake secrets into the image. Supply database URLs, signing keys, and
session keys through the platform's secret mechanism and environment
variables read by your application.

The `full` starter adds SQLx and Askama. It defaults to an in-memory SQLite
database for local use; set `DATABASE_URL` to a persistent SQLite file for a
small single-host deployment.

## Health probes

```rust
app.serve_liveness("/health/live")?;
app.serve_readiness(
    "/health/ready",
    keldstone::Health::new().check("dependencies", || {
        app_ready_flag.load(std::sync::atomic::Ordering::Relaxed)
    }),
)?;
```

Readiness checks can be synchronous closures or async checks
(`Health::check_async`) with a per-check timeout. Sync helpers report not ready
while an async check is configured; use a background probe plus an `AtomicBool`
when a synchronous check needs shared state. Use liveness for process restarts
and readiness for load-balancer membership.

## Shared state

In-process sessions and rate-limit buckets are appropriate for a single
instance. For multiple replicas, use the opt-in `keldstone-redis` crate:

- `RedisSessionStore` for shared sessions;
- `RedisRateLimitStore` for a shared fixed-window limiter;
- `RedisIdempotencyStore` and `RedisResponseCacheStore` for shared middleware
  state;
- `RedisLoginLockoutStore` (`auth-lockout`) for shared per-account login
  lockout.

These stores use a `redis::aio::ConnectionManager`; rate-limit store errors
fail open, so monitor Redis availability and reflect it in readiness if rate
limiting is a control requirement. Redis Cluster and Sentinel discovery are
not bundled. Use a shared SQLx store and synchronized clocks for
`keldstone-auth-saml` (or `keldstone-auth-sso`) when multiple instances handle
logins. `keldstone-cache`'s Redis singleflight and `keldstone-jobs` queue
concurrency/rate limits use shared backend state: all replicas must use the
same Redis prefix and the same job limits, and Redis limits do not count
pre-existing running jobs until they finish or expire.

## Reverse proxy and TLS boundaries

Terminate TLS at a trusted reverse proxy when appropriate and configure
`TrustedProxies` with the exact proxy addresses:

```rust
let app = App::new(())
    .layer(keldstone::TrustedProxies::loopback())
    .layer(keldstone::SecurityHeaders::new());
```

`X-Forwarded-For` and `X-Forwarded-Proto` are ignored unless the immediate peer
is trusted. Do not trust all peers. If the built-in OpenAPI docs page is
exposed, adjust the CSP for its inline script/fetch or serve it separately.

For direct TLS, use `TlsConfig` and `TransportConfig`; for HTTP/2 use the
`http2` feature and ALPN. Review `docs/limitations.md` for supported TLS
and HTTP/2 boundaries.

## HTTP/3 and QUIC

Enable the `http3` feature (or `batteries`) and configure
`TransportConfig::http3` with a TLS certificate. The listener serves HTTP/3 on
UDP on the same port as the TCP listener, while TCP continues to serve
HTTP/1.1 and, when configured, HTTP/2. Open the same port for UDP as for TCP
in firewalls and load balancers.

Protocol discovery is deployment-owned: publish an `Alt-Svc` response (for
example from the reverse proxy) or configure your load balancer to advertise
HTTP/3. Clients without QUIC/UDP fall back to TCP. The server does not generate
`Alt-Svc` records or public-address discovery.

HTTP/3 requires TLS 1.3. The first Keldstone HTTP/3 surface disables 0-RTT and
does not implement WebTransport, extended CONNECT, server push, or trailer
visibility. Review the HTTP/3 notes in [the framework guide](framework.md) and
[limitations](limitations.md).

## Reverse-proxy examples

**Caddy**

```caddyfile
api.example.com {
    reverse_proxy 127.0.0.1:3000
}
```

**nginx**

```nginx
server {
    listen 443 ssl http2;
    server_name api.example.com;

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
    }
}
```

## systemd

```ini
[Unit]
Description=Keldstone API
After=network.target

[Service]
Type=simple
User=keldstone
WorkingDirectory=/opt/keldstone
EnvironmentFile=/etc/keldstone/env
ExecStart=/opt/keldstone/my-api
Restart=on-failure
RestartSec=2

[Install]
WantedBy=multi-user.target
```

The starter handles SIGINT and SIGTERM via the same graceful-shutdown hook, so
`systemctl stop` gets the existing drain behavior. Review the
`shutdown_grace`, write, and body-read timeouts for your workload.

For socket activation, enable the `systemd` feature (which uses `listenfd`),
configure a `.socket` unit, and call `App::bind_systemd`; inherited TCP and
Unix stream listeners are supported, while UDP/HTTP3 activation is not. For
reverse-proxy deployments on one host, the optional `uds` feature binds a
Unix-domain socket with explicit permissions (`UnixBindOptions`); plain HTTP/1.1
is the primary mode, TLS/HTTP2 reuse the stream engine, and HTTP/3 is rejected
on UDS. Ensure the socket directory is writable by the service user and that
stale paths are handled by your deployment unit rather than silently removed.

## Database migrations

Run migrations as a separate deploy step with your SQLx migration runner.
`keldstone-sqlx` wraps a pool and does not schedule migrations automatically.
Use one migrator instance per deployment rather than starting a migration from
every replica. The `full` starter runs its bundled demo migration at startup
only to make local development zero-config; move that step to deployment
migrations for production.

## Background workers

- Run the worker as its own process (the full starter uses `keldstone dev --bin
  worker` or a release build of the worker binary) with the same database/Redis
  configuration as the HTTP server.
- Run SQLx migrations and create the job schema with `setup_sqlite`,
  `setup_postgres`, or `setup_mysql` before starting workers. Redis uses
  `keldstone_jobs:*` keys under the configured prefix and needs no schema. SQL
  setup also creates `keldstone_jobs_queue_state` for queue rate limits; custom
  migrations must create it before enabling those limits.
- If you enable `Worker::queue_concurrency` or `Worker::queue_rate_limit`,
  configure the same limits on every worker that consumes that queue. A worker
  without them can claim jobs and bypass the limit.
- Keep worker leases reasonable and handlers idempotent: a crashed worker's
  lease expires and the job may run again. Monitor failed jobs and use
  `keldstone jobs -- list --status failed` for triage.
- Set SMTP/webhook credentials through environment or secret management and
  verify TLS. Use capture transports only in tests.
- Drain workers on SIGTERM; size the deployment grace period for in-flight
  jobs.

## Operational checklist

- configure `KELDSTONE_ADDR` and any secret environment variables;
- enable `SecurityHeaders` and configure trusted proxies;
- expose liveness/readiness endpoints;
- choose `metrics` + your exporter/OpenTelemetry provider if needed;
- use `keldstone-redis` for shared sessions, rate limits, idempotency,
  response caching, and login lockout in multi-instance deployments;
- expose both TCP and UDP on the public HTTP/3 port and publish protocol
  discovery when HTTP/3 is enabled;
- set multipart and engine body limits to match the largest intended upload;
- review graceful-shutdown and body/write timeouts;
- generate clients from the starter's manifest v2 and review client-side
  constraint failures as early validation;
- bridge `keldstone.request` tracing spans to your OpenTelemetry subscriber when
  distributed tracing is required.
