# Deployment examples

## Build a release binary

```sh
cargo build --release
RUSTIFY_ADDR=0.0.0.0:3000 ./target/release/my-api
```

Use individual features when the full `batteries` surface is not needed:

```toml
rustify = { version = "1.0.0", features = ["tls", "http2", "security", "health", "metrics"] }
```

## Container image

The `rustify new` starters include a multi-stage Dockerfile:

```dockerfile
FROM rust:1 AS build
WORKDIR /app
COPY . .
RUN cargo build --release

FROM debian:bookworm-slim
COPY --from=build /app/target/release/my-api /usr/local/bin/app
ENV RUSTIFY_ADDR=0.0.0.0:3000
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
ENV RUSTIFY_ADDR=0.0.0.0:3000
EXPOSE 3000
CMD ["app"]
```

Do not bake secrets into the image. Supply database URLs, signing keys, and
session keys through the platform's secret mechanism and environment
variables read by your application.

## Health probes

```rust
app.serve_liveness("/health/live")?;
app.serve_readiness(
    "/health/ready",
    rustify::Health::new().check("dependencies", || {
        app_ready_flag.load(std::sync::atomic::Ordering::Relaxed)
    }),
)?;
```

Readiness checks are synchronous. Keep a background task that probes the
database/cache and updates an `AtomicBool` or similar state; do not run an
async query inside the check closure. Use liveness for process restarts and
readiness for load-balancer membership.

## Reverse proxy and TLS boundaries

Terminate TLS at a trusted reverse proxy when appropriate and configure
`TrustedProxies` with the exact proxy addresses:

```rust
let app = App::new(())
    .layer(rustify::TrustedProxies::loopback())
    .layer(rustify::SecurityHeaders::new());
```

`X-Forwarded-For` and `X-Forwarded-Proto` are ignored unless the immediate peer
is trusted. Do not trust all peers. If the built-in OpenAPI docs page is
exposed, adjust the CSP for its inline script/fetch or serve it separately.

For direct TLS, use `TlsConfig` and `TransportConfig`; for HTTP/2 use the
`http2` feature and ALPN. Review `docs/limitations.md` for supported TLS
and HTTP/2 boundaries.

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
Description=Rustify API
After=network.target

[Service]
Type=simple
User=rustify
WorkingDirectory=/opt/rustify
EnvironmentFile=/etc/rustify/env
ExecStart=/opt/rustify/my-api
Restart=on-failure
RestartSec=2

[Install]
WantedBy=multi-user.target
```

The starter handles SIGINT and SIGTERM via the same graceful-shutdown hook, so
`systemctl stop` gets the existing drain behavior. Review the
`shutdown_grace`, write, and body-read timeouts for your workload.

## Database migrations

Run migrations as a separate deploy step with your SQLx migration runner.
`rustify-sqlx` wraps a pool and does not schedule migrations automatically.
Use one migrator instance per deployment rather than starting a migration from
every replica.

## Operational checklist

- configure `RUSTIFY_ADDR` and any secret environment variables;
- enable `SecurityHeaders` and configure trusted proxies;
- expose liveness/readiness endpoints;
- choose `metrics` + your exporter/OpenTelemetry provider if needed;
- use the `sessions` shared store for multi-instance deployments;
- set multipart and engine body limits to match the largest intended upload;
- review graceful-shutdown and body/write timeouts;
- keep the Node client generator on the manifest-v1 pipeline until coordinated
  manifest-v2 client support is released.
