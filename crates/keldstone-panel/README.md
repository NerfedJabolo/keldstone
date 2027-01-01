# keldstone-panel

Optional embedded developer panel for Keldstone applications. It exposes the
registered route catalog, schema information, a same-origin HTTP request
tester, streaming response views, manifest v5/OpenAPI downloads, a bounded
metadata-only request log, and (with the optional `metrics` feature) a
read-only Prometheus metrics view. Optional workbench features add read-only
webhook, audit, flag, and migration views plus opt-in mutations.

```rust
use keldstone::App;
use keldstone_panel::Panel;

let mut app = App::new(());
// Register application routes first.
Panel::new().mount(&mut app, "/_keldstone").unwrap();
```

Open `/_keldstone/` in a browser while developing. The panel:

- defaults to loopback-only access;
- rejects non-loopback effective request authorities in loopback mode to
  mitigate DNS rebinding
  (and offers an explicit host allowlist for remote use);
- rejects in-process `TestClient` requests because they have no peer address;
  use a loopback `TestServer` for panel tests;
- uses only same-origin browser requests and never proxies application traffic;
- is an explicit opt-in and adds no dependencies to core `keldstone`;
- keeps request bodies, endpoint URLs, signing secrets, credentials, and
  flag-subject lists out of the workbench responses; configured views expose the
  bounded metadata described in the panel guide;
- embeds all frontend assets, so no npm build step is needed;
- keeps every observation view read-only and gated by the same loopback and
  `Panel::authorize` checks as the rest of the panel;
- keeps webhook, audit, flag, and migration views behind opt-in Cargo features
  and provider handles, registering each endpoint only when configured;
- gates mutations behind `Panel::allow_mutations()`, a per-mount CSRF token,
  and a same-origin `Origin` check.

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
| `webhooks` | no | Adds `Panel::with_webhooks`, read-only endpoint/delivery metadata, and opt-in redelivery. |
| `audit` | no | Adds `Panel::with_audit` and the bounded read-only audit view. |
| `flags` | no | Adds `Panel::with_flag_store`/`Panel::with_flag_set`, the read-only flag view, and opt-in temporary overrides. |
| `migrations` | no | Adds `Panel::with_migration_status_provider` and the read-only migration status view. |

Disable default features with `default-features = false` when the OpenAPI
snapshot is not wanted. The `metrics`, `jobs`, `mail`, `webhooks`, `audit`,
`flags`, and `migrations` views are opt-in and default off.

## Workbench views

Each workbench provider is registered independently. Mounting is unchanged:
pass the provider handle to `Panel` before mounting, and the panel registers
only the endpoints that have a provider.

```rust
use keldstone::App;
use keldstone_panel::Panel;

let mut app = App::new(());
// Register application routes first.
Panel::new()
    .with_webhooks(webhook_dispatcher)
    .with_audit(audit_log)
    .with_flag_store(flag_store.clone())
    .with_migration_status_provider(move || {
        let pool = pool.clone();
        async move {
            keldstone_sqlx::migration_readiness(&pool, "migrations")
                .await
                .map(|startup| startup.report)
                .map_err(|error| error.to_string())
        }
    })
    .mount(&mut app, "/_keldstone")?;
```

The migration provider is application code: the panel does not choose a
database or migration directory, create a migration table, or apply migrations.
The example uses the strictly read-only `migration_readiness` helper; choose
whatever application-specific provider fits the deployment. Provider error text
is not echoed to the browser; the panel returns a generic
`migration_provider_failed` error.

| Provider | Builder | View data and limits |
| --- | --- | --- |
| Webhooks | `Panel::with_webhooks(dispatcher)` | Endpoint topics/state/failure counts and delivery status/attempts/last status. Endpoint URLs, signing secrets, and delivery payloads are never returned. `limit` is capped at 200 and `offset` at 10,000; `owner`/`topic`/`endpoint`/`status` filters are bounded. |
| Audit | `Panel::with_audit(AuditLog)` | Bounded `AuditQuery` pages filtered by actor kind/id, action, target, outcome, request id, and timestamp range. Result pages default to 50 and cap at 200. Application audit metadata is shown, so keep secrets out of metadata. |
| Flags | `Panel::with_flag_store(FlagStore)` or `Panel::with_flag_set(FlagSet)` | Flag names, defaults, rollout percentages, and allow/deny counts. Subject lists are never exposed. `FlagSet` is read-only. |
| Migrations | `Panel::with_migration_status_provider(...)` | Per-migration version/description/state, pending/dirty/verified/up-to-date summary. The panel never applies migrations. |

Every workbench endpoint uses the same loopback policy and `Panel::authorize`
gate as the rest of the panel. Meta exposes `features.<view>.supported` and
`features.<view>.configured`; the UI hides tabs whose provider is not
configured.

## Mutations and CSRF

Mutations are off by default. `Panel::allow_mutations()` enables the two
state-changing endpoints, and only when their provider is also configured:

- `POST {base}/api/webhooks/deliveries/{id}/redeliver.json` requires a webhook
  dispatcher and redelivers a dead-lettered delivery through the dispatcher. It
  creates a new delivery id, leaves the original record untouched, and uses the
  endpoint's current URL and signing key under the configured URL policy.
- `POST {base}/api/flags/override.json` requires a `FlagStore` and temporarily
  changes one known flag's default value with `FlagStore::replace` semantics.
  Overrides are process-local and temporary: a reload or restart may restore
  the configured source, and the panel never writes the source file. Existing
  allow/deny/rollout rules are preserved.

Mutation requests still pass the loopback and `Panel::authorize` checks. They
also require:

- a same-origin `Origin` header matching the request's effective authority and
  scheme; a present `Sec-Fetch-Site` header must be `same-origin`;
- the per-mount CSRF token from `GET {base}/api/meta.json` in the header named
  by `features.mutations.csrfHeader` (default `x-keldstone-panel-csrf`);
- for the flag override only, an `application/json` body of at most 8 KiB.

The token is generated when the panel is mounted. Mutation endpoints are not
registered at all when mutations are off, so they return 404. Failures use
static, machine-readable JSON bodies such as
`{"error":{"code":"csrf_rejected","message":"missing or invalid CSRF token"}}`;
provider, store, and signing details are never echoed.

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
stored. The panel's own paths are excluded, paths are truncated to at most 512
bytes on a UTF-8 character boundary, and capacity is clamped to `1..=1024`
entries. The log is in-memory only, per-process, newest-first, and is lost on
restart.

The **Request timeline** is not a distributed trace store or a full trace UI:
it has no spans, parent/child links, sampling, or trace-context propagation.
OpenTelemetry/tracing integration belongs to the core `keldstone-trace` layer,
not this panel.

## Prometheus metrics

Enable the optional panel feature:

```toml
[dependencies]
keldstone-panel = { version = "1.5.2", features = ["metrics"] }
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

Observation endpoints are read-only; mutation endpoints are opt-in and also
require CSRF and same-origin validation. All endpoints are served under the
configured base path, and browser requests are same-origin only.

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
| `GET {base}/api/webhooks/endpoints.json` | `webhooks` feature and dispatcher configured | Bounded endpoint metadata (no URLs or keys) |
| `GET {base}/api/webhooks/deliveries.json` | `webhooks` feature and dispatcher configured | Bounded delivery metadata (no payloads) |
| `POST {base}/api/webhooks/deliveries/{id}/redeliver.json` | `webhooks`, dispatcher, and `Panel::allow_mutations()` | Redeliver one dead-lettered delivery |
| `GET {base}/api/audit.json` | `audit` feature and audit log configured | Bounded filtered audit event page |
| `GET {base}/api/flags.json` | `flags` feature and flag store/set configured | Flag metadata without subject lists |
| `POST {base}/api/flags/override.json` | `flags`, flag store, and `Panel::allow_mutations()` | Temporary process-local flag default override |
| `GET {base}/api/migrations.json` | `migrations` feature and provider configured | Read-only migration report |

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
request log, the metrics endpoint, all workbench views, and mutation endpoints.
Put the panel behind application middleware if needed, mount it after
application routes, and never expose it through an untrusted proxy.

Applications that enable `SecurityHeaders` must configure a compatible CSP; the
panel exports `RECOMMENDED_CSP` for that purpose. The embedded UI uses no inline
scripts or style attributes, and renders route, request-log, and metrics
metadata with DOM text APIs rather than HTML injection. The same text-only
rendering applies to workbench metadata.

The metrics view and request timeline expose development-time traffic metadata.
They are diagnostics, not production monitoring: there is no durable storage,
no historical querying, no multi-process aggregation, and no full distributed
tracing.

Workbench views are deployment-wide snapshots from the configured providers,
not per-tenant admin APIs. In multi-tenant applications, combine
`Panel::allow_remote()` with a strict `Panel::authorize` check, rate limiting,
and application-level protections before exposing the panel beyond local
development. The webhook view never returns delivery payloads, endpoint URLs,
or signing secrets, and the audit view only exposes the fields returned by the
configured `AuditLog`.
