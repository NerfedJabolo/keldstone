# keldstone-panel

Optional embedded developer panel for Keldstone applications. It exposes the
registered route catalog, schema information, a same-origin HTTP request
tester, streaming response views, manifest v5/OpenAPI downloads, a bounded
metadata-only request log, and (with the optional `metrics` feature) a
read-only Prometheus metrics view.

```rust
use keldstone::App;
use keldstone_panel::Panel;

let mut app = App::new(());
// Register application routes first.
Panel::new().mount(&mut app, "/_keldstone").unwrap();
```

Open `/_keldstone/` in a browser while developing. The panel:

- defaults to loopback-only access;
- uses only same-origin browser requests and never proxies application traffic;
- is an explicit opt-in and adds no dependencies to core `keldstone`;
- exposes no application state, request values, or secrets;
- embeds all frontend assets, so no npm build step is needed;
- keeps every observation view read-only and gated by the same loopback and
  `Panel::authorize` checks as the rest of the panel.

Try the runnable demo application:

```sh
cargo run -p keldstone-panel --example dev_panel
# open http://127.0.0.1:3000/_keldstone/
```

It demonstrates typed CRUD, query/header inputs, NDJSON streaming input, SSE
streaming output, multipart upload, a typed WebSocket route, and a raw route.
The mounted panel enables its bounded request log; run the example with
`--features metrics` to also exercise the Prometheus metrics view.

See [docs/panel.md](../../docs/panel.md) for mounting, access control, CSP
configuration with `SecurityHeaders`, browser limitations, and deferred
features.

## Cargo features

| Feature | Default | Effect |
| --- | --- | --- |
| `openapi` | yes | Captures an OpenAPI snapshot and adds `GET {base}/api/openapi.json`. |
| `metrics` | no | Enables `keldstone/metrics` and `Panel::with_metrics`. |
| `jobs` | no | Adds `Panel::with_job_client` and the read-only Jobs view. |
| `mail` | no | Adds `Panel::with_mail_activity` and the read-only Mail view. |

Disable default features with `default-features = false` when the OpenAPI
snapshot is not wanted. The `metrics`, `jobs`, and `mail` views are opt-in.

## Request log and request timeline

`Panel::with_request_log(capacity)` installs an in-process middleware and adds
two views:

- **Request log** keeps the original flat list and per-route aggregates.
- **Request timeline** displays the same entries in time order (newest first)
  with filtering by text (path, request ID, method, or status), method, and
  status class (`2xx`, `3xx`, `4xx`, `5xx`).

Both views are read-only and use the bounded, metadata-only request log:
method, path without query, status, latency in milliseconds, timestamp in
seconds, and request ID when the application enables request-id middleware
(`App::with_request_id`). Headers, cookies, query strings, and bodies are never
stored. The panel's own paths are excluded, paths are truncated to 512 bytes,
and capacity is clamped to `1..=1024` entries. The log is in-memory only,
per-process, newest-first, and is lost on restart.

The **Request timeline** is not a distributed trace store or a full trace UI:
it has no spans, parent/child links, sampling, or trace-context propagation.
OpenTelemetry/tracing integration belongs to the core `keldstone-trace` layer,
not this panel.

## Prometheus metrics

Enable the optional panel feature:

```toml
[dependencies]
keldstone-panel = { version = "1.1.1", features = ["metrics"] }
```

The `metrics` feature enables `keldstone/metrics`. Create a core registry, install
it on the application for collection, and pass the same handle to the panel for
read-only display:

```rust
use keldstone::{App, Metrics};
use keldstone_panel::Panel;

let metrics = Metrics::new();
let mut app = App::new(()).with_metrics(metrics.clone());
// Register application routes, then mount the panel last.

Panel::new()
    .with_request_log(256)
    .with_metrics(metrics)
    .mount(&mut app, "/_keldstone")?;
```

The panel only reads the registry; it does not collect metrics by itself.
Mounting with a registry registers:

```text
GET {base}/api/metrics
Content-Type: text/plain; version=0.0.4; charset=utf-8
```

The response is the core Prometheus text exposition. The endpoint is absent
(404) unless the `metrics` feature is enabled and `Panel::with_metrics` is used.
The UI's **Metrics** view shows a clear empty state when support or a registry
is missing, and refreshes from the endpoint on demand. The meta endpoint
exposes `features.metrics.supported` and `features.metrics.configured` so the
UI can distinguish those states.

Core metrics are recorded with low-cardinality route templates (`method`,
`route`, `status`) rather than concrete request paths; the panel does not add
paths, query strings, headers, request IDs, or bodies to the output. Because
panel endpoints are application routes, enabling core metrics on the app also
records the panel's own route templates in the same registry. Treat the
registry as trusted input: route templates and any application-defined labels
remain visible through the metrics view.

## Endpoints

All endpoints are read-only and served under the configured base path. Browser
requests must be same-origin.

| Endpoint | Availability | Purpose |
| --- | --- | --- |
| `GET {base}` | Always | Redirect to `{base}/` |
| `GET {base}/` | Always | Embedded dashboard |
| `GET {base}/assets/{*path}` | Always | Embedded, allowlisted CSS/JS modules |
| `GET {base}/api/meta.json` | Always | API version, panel version, base path, feature availability |
| `GET {base}/api/catalog.json` | Always | Snapshot of `App::route_catalog()` |
| `GET {base}/api/manifest-v5.json` | Always | Snapshot of the manifest v5 export |
| `GET {base}/api/openapi.json` | `openapi` feature | OpenAPI snapshot |
| `GET {base}/api/requests.json` | Always | Bounded request log (returns `enabled: false` until logging is configured) |
| `GET {base}/api/metrics` | `metrics` feature and registry configured | Prometheus text exposition |
| `GET {base}/api/jobs.json` | `jobs` feature and job client configured | Read-only job summaries |
| `GET {base}/api/mail.json` | `mail` feature and activity configured | Read-only mail summaries |

All panel responses use `Cache-Control: no-store`,
`X-Content-Type-Options: nosniff`, a restrictive CSP, and `Referrer-Policy:
no-referrer`. Unknown assets and denied requests return Problem Details
responses. Manifest and OpenAPI capture failures do not take down the route
catalog; the UI disables unavailable downloads and shows the capture error in
the meta metadata.

The panel exports manifest **v5** (the current format). v4 and earlier exports
remain available through the core `App` methods and the `keldstone` CLI.

## Access control and limits

`Panel::new()` allows requests only from loopback peers; a request with no peer
address is treated as non-loopback. Use `Panel::allow_remote()` to opt in to
remote access and `Panel::authorize(...)` to add an application-supplied check.
The authorizer runs for every panel endpoint, including assets, exports, the
request log, and the metrics endpoint. Put the panel behind application
middleware if needed, mount it after application routes, and never expose it
through an untrusted proxy.

Applications that enable `SecurityHeaders` must configure a compatible CSP; the
panel exports `RECOMMENDED_CSP` for that purpose. The embedded UI uses no inline
scripts or style attributes, and renders route, request-log, and metrics
metadata with DOM text APIs rather than HTML injection.

The metrics view and request timeline expose development-time traffic metadata.
They are diagnostics, not production monitoring: there is no durable storage,
no historical querying, no multi-process aggregation, and no full distributed
tracing.
