# Developer panel

`keldstone-panel` is an optional companion crate that embeds a dev-oriented
dashboard in a Keldstone application. It lists the registered routes and their
schemas, lets you send requests to the real application from the browser, view
streaming responses, test a WebSocket route, and download the current manifest
v5 or OpenAPI document. Optional workbench features add read-only webhook,
audit, flag, and migration views plus opt-in mutations.

The panel is an explicit opt-in. It adds no dependencies to the default
`keldstone` build, is loopback-only by default, and has no server-side request
proxy.

## Example application

The crate includes a runnable demo with an in-memory widgets CRUD API, query
and header inputs, NDJSON streaming input, an SSE stream, multipart upload, a
typed WebSocket route, and a raw ping route:

```sh
cargo run -p keldstone-panel --example dev_panel
# open http://127.0.0.1:3000/_keldstone/
```

The example mounts the panel after all routes, enables streaming request bodies
for the NDJSON route, and prints the demo, panel, and OpenAPI URLs.

## Starter opt-in

Generate a project with the panel dependency and debug-only mount:

```sh
keldstone new my-api --with-panel
cd my-api
keldstone dev
# open http://127.0.0.1:3000/_keldstone/
```

The generated starter mounts the panel in `src/main.rs` only under
`#[cfg(debug_assertions)]`, prints the panel URL at startup, and adds a short
README note. Release builds do not mount it. `src/lib.rs` remains unchanged, so
the exporter and catalog do not include panel routes. `keldstone dev` watches the
project and restarts after source/config changes.

## Mounting

Add the companion crate and mount the panel **after** registering the routes it
should expose:

```rust
use keldstone::App;
use keldstone_panel::Panel;

let mut app = App::new(());
app.get("/users/{id}")
    .input::<GetUser>()
    .handle(get_user)?;

Panel::new().mount(&mut app, "/_keldstone")?;
```

Open `/_keldstone/`. The panel captures a point-in-time snapshot of the route
catalog, manifest v5, and OpenAPI document when `mount` runs. Routes registered
after mounting are not in that snapshot, and the panel does not list its own
endpoints. Mount the panel last.

The mount path must be a dedicated non-root path beginning with `/`; trailing
slashes are normalized, and segments must use ordinary path characters.
`PanelMountError` reports invalid paths, snapshot failures, and route
conflicts.

## Optional workbench features

The workbench features are opt-in and default off. Each endpoint is registered
only when its provider handle is passed to `Panel` before mounting.

| Feature | Builder | Adds |
| --- | --- | --- |
| `webhooks` | `Panel::with_webhooks(dispatcher)` | Read-only endpoint/delivery metadata and, with mutations enabled, redelivery. |
| `audit` | `Panel::with_audit(log)` | Bounded read-only audit event pages. |
| `flags` | `Panel::with_flag_store(store)` or `Panel::with_flag_set(set)` | Read-only flag metadata and, for a store with mutations enabled, temporary overrides. |
| `migrations` | `Panel::with_migration_status_provider(provider)` | Read-only migration status from an application-supplied async provider. |

The webhook view returns endpoint topics/state/failure counts and delivery
status/attempts/last status, but never endpoint URLs, signing secrets, IDs of
secret material, or delivery payloads. Delivery pages default to 50 rows, cap
`limit` at 200, and cap `offset` at 10,000; `owner`, `topic`, `endpoint`, and
`status` filters are bounded. The audit view forwards the safe `AuditQuery`
filters and bounds pages to 200 events. Audit metadata is application-supplied
and visible, so keep secrets out of it.

The flag view lists names, defaults, rollout percentages, and allow/deny counts
without exposing subject lists. `FlagSet` support is read-only. The migration
view renders the provider's report (per-migration state plus
pending/dirty/verified/up-to-date summary) and never chooses a database or
migration directory, creates a migration table, or applies migrations. Provider
errors become a generic `migration_provider_failed` response.

The embedded UI adds a tab for each configured view and hides tabs whose
provider is unavailable. Every view applies the same loopback and
`Panel::authorize` gates as the rest of the panel.

## Access control

`Panel::new()` allows requests only from loopback peers. A request with no peer
address is treated as non-loopback. Loopback mode also requires the request
`Host` header to name a loopback host (`localhost` or a loopback IP literal),
which prevents a DNS-rebinding page from reaching the panel through a
loopback peer. IPv4-mapped IPv6 loopback addresses (for example
`::ffff:127.0.0.1` from a dual-stack listener) are canonicalized before the
peer and `Host` checks.

The panel's host gate reads only the literal `Host` header. The raw request
snapshot passed to the panel does not carry the HTTP/2 or HTTP/3 `:authority`
pseudo-header, so HTTP/2 and HTTP/3 panel clients must send a `Host` header
matching `:authority` (the HTTP layer rejects mismatches) or the request is
denied. HTTP/1.1 browsers and the loopback dev server send `Host`. The
`DevErrorPage` does not have this limitation: it reads the request authority
when `Host` is absent. `Panel::allowed_hosts(...)` has the same constraint.

This is suitable for local development and can unexpectedly block in-process
test clients: `TestClient` has no TCP peer address, so panel requests through
it receive 403. Use a real loopback `TestServer` for panel tests.

Remote access requires an explicit opt-in:

```rust
use keldstone::sessions::Session;
use keldstone_panel::Panel;

Panel::new()
    .allow_remote()
    .authorize(|request, extensions| {
        extensions
            .get::<Session>()
            .and_then(|session| session.get::<String>("user"))
            .is_some()
    })
    .mount(&mut app, "/_keldstone")?;
```

`authorize` receives the raw request and the request extensions map, so it can
inspect headers, cookies, sessions, and other middleware extensions. It may
capture cloned application state. It runs for every panel endpoint, including
assets, downloads, workbench views, and mutation endpoints. If no authorizer is
provided, protect the panel path with your application middleware or keep it on
loopback.

`Panel::allowed_hosts(...)` optionally pins the accepted host names. Exactly
one of an authorizer, a strict Host allowlist, or an application-level gate is
recommended whenever remote access is enabled; a same-origin check by itself is
not sufficient to distinguish a rebound hostname from the intended panel host.

Applications behind a local reverse proxy can make remote traffic appear to
come from a loopback peer. Do not expose the panel path through an untrusted
proxy, and use an authorizer for any non-local exposure.

The browser request tester calls the application's real routes. Those routes
remain governed by the application's normal authentication, CSRF, rate-limit,
and other middleware. The panel does not bypass CSRF because it never proxies
those requests.

Mutation endpoints have an additional panel-local gate described below. Make
the authorizer strict enough for the deployment-wide workbench views when using
`allow_remote()`.

## Content Security Policy

Panel responses set a restrictive CSP that allows only the embedded
same-origin assets:

```text
default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self';
img-src 'self' data:; font-src 'self'; base-uri 'none'; frame-ancestors 'none';
form-action 'none'
```

If your application enables `SecurityHeaders`, its CSP is applied after the
panel response and its default `default-src 'none'` policy will block the
panel. Configure the panel policy when mounting:

```rust
use keldstone::SecurityHeaders;
use keldstone_panel::{Panel, RECOMMENDED_CSP};

let mut app = App::new(())
    .layer(
        SecurityHeaders::new()
            .content_security_policy(RECOMMENDED_CSP)?,
    );
Panel::new().mount(&mut app, "/_keldstone")?;
```

The embedded UI does not use inline scripts or style attributes.

## Routes and endpoints

The dashboard is served under the configured base path:

| Endpoint | Purpose |
| --- | --- |
| `GET {base}` | Redirect to `{base}/` |
| `GET {base}/` | Embedded dashboard |
| `GET {base}/assets/{*path}` | Embedded, allowlisted CSS/JS modules |
| `GET {base}/api/meta.json` | API version, panel version, base path, and export availability |
| `GET {base}/api/catalog.json` | Snapshot of `App::route_catalog()` |
| `GET {base}/api/manifest-v5.json` | Snapshot of the manifest v5 export |
| `GET {base}/api/openapi.json` | OpenAPI snapshot when the `openapi` panel feature is enabled |
| `GET {base}/api/requests.json` | Bounded request log (metadata only) |
| `GET {base}/api/metrics` | Prometheus text when `metrics` is enabled and a registry is configured |
| `GET {base}/api/jobs.json` | Read-only job summaries when `jobs` is enabled and a client is configured |
| `GET {base}/api/mail.json` | Read-only mail summaries when `mail` is enabled and activity is configured |
| `GET {base}/api/webhooks/endpoints.json` | Bounded endpoint metadata when `webhooks` and a dispatcher are configured |
| `GET {base}/api/webhooks/deliveries.json` | Bounded delivery metadata when `webhooks` and a dispatcher are configured |
| `POST {base}/api/webhooks/deliveries/{id}/redeliver.json` | Redeliver a dead-lettered delivery when `webhooks` is configured and `Panel::allow_mutations()` is set |
| `GET {base}/api/audit.json` | Bounded audit event page when `audit` and `AuditLog` are configured |
| `GET {base}/api/flags.json` | Flag metadata when `flags` and a store or flag set are configured |
| `POST {base}/api/flags/override.json` | Temporary process-local flag default override when `flags`, a store, and `Panel::allow_mutations()` are configured |
| `GET {base}/api/migrations.json` | Read-only migration report when `migrations` and a provider are configured |

All panel responses use `Cache-Control: no-store` and
`X-Content-Type-Options: nosniff`. Unknown assets and denied requests return
Problem Details responses. Manifest and OpenAPI capture failures do not take
down the route catalog; the UI disables unavailable downloads and shows the
capture error in the meta metadata.

The panel exports manifest **v5** (the current format). v4 and earlier exports
remain available through the core `App` methods and the `keldstone` CLI.
The panel's `openapi` feature is enabled by default; disable it with
`default-features = false` to omit the OpenAPI snapshot and endpoint.

## Request tester

For typed HTTP routes, the tester renders controls from the route input
contract:

- path, query, and header fields with required/optional and constraint hints;
- path values encoded with the same rules as named-route rendering;
- repeated query/header fields as one value per line;
- JSON body editing for JSON, URL-encoded, and multipart inputs;
- file controls for multipart file fields;
- NDJSON input for `requestStream` routes, sent as a `ReadableStream` where the
  browser supports streaming request bodies;
- a raw-request mode that sends an explicit method, path, headers, and body.

Cookie fields are listed for context but are not editable in the panel:
browser JavaScript cannot set an `Cookie` header. Existing same-origin cookies
(including the user's session) are sent automatically by the browser.
Browser-forbidden headers are rejected before sending. Request history is
bounded and in-memory only (method/path/status/latency). The explicit **Save
request** action stores the request in browser `localStorage`; saved requests
may include headers or bodies, and the panel includes a warning plus a clear
control.

`Panel::with_request_log(capacity)` installs a metadata-only middleware and
adds a **Request log** view with per-route aggregates. Entries contain method,
path without query, status, latency, and timestamp; headers, cookies, query
strings, and bodies are never stored. The panel's own paths are filtered.
The same bounded data backs a **Request timeline** view with method/status
filters, request-id display, and duration ordering; it is a metadata-only
timeline, not a distributed trace store.

With the non-default `metrics` feature, `Panel::with_metrics(metrics)` adds a
read-only **Metrics** view and `GET /api/metrics` Prometheus-text endpoint.
The application also passes the same registry to `App::with_metrics`; the panel
only reads route-template metrics and applies its normal loopback/authorizer
gating. The Metrics view and endpoint are absent unless both the feature and
registry are configured. See the crate README for the feature matrix and
limits.

Named **environment** header presets are stored in browser `localStorage` and
applied on send; request-specific headers take precedence and environments
cannot change the target origin. With the optional `jobs` feature,
`Panel::with_job_client(client)` adds a read-only **Jobs** view of bounded job
summaries (no payloads, logs, or errors). With the optional `mail` feature,
`Panel::with_mail_activity(activity)` and a `Mailer` configured with
`.with_activity(...)` add a read-only **Mail** view of subject/recipient-count/
HTML/attachment/delivery summaries; bodies and addresses are never exposed.
Starters enable the request log by default.

Responses show status, headers, timing, and body. JSON is formatted when
possible; SSE, NDJSON, and raw-byte responses are displayed incrementally with
a stop control and bounded display limits. Streaming request-body uploads
depend on current browser fetch support; the panel reports an error if the
browser cannot send a `ReadableStream` body.

The tester executes requests directly from the page and validates that the
target remains on the panel's origin. It contains no server-side request
forwarding endpoint.

## Mutations and CSRF

State-changing panel operations are off by default. `Panel::allow_mutations()`
adds webhook redelivery and temporary flag overrides only for configured
providers; without it those routes are not registered (404). The UI shows the
mutation controls disabled when the meta response says mutations are off.

Mutation requests still pass the loopback and `authorize` gates, and
additionally require:

- a same-origin `Origin` header whose scheme and authority match the request
  host; a present `Sec-Fetch-Site` header must be `same-origin`;
- the per-mount CSRF token from `GET {base}/api/meta.json`, sent in the header
  named by `features.mutations.csrfHeader` (default
  `x-keldstone-panel-csrf`); read the token itself from
  `features.mutations.csrfToken` in that metadata payload;
- for flag overrides, a JSON body of at most 8 KiB.

The token is generated at mount, exposed only through the panel metadata, and
compared in constant time. It protects panel-local mutations; it does not
replace the application's authentication or authorization model. The
same-origin check is not a substitute for the loopback Host restriction or a
remote Host allowlist.

Webhook redelivery delegates to the configured dispatcher. Only dead-lettered
deliveries are eligible, the original record is left intact, the new delivery
gets a new ID, and the endpoint's current URL and signing key are used under
the configured URL policy. The panel never returns delivery payloads, endpoint
URLs, or signing secrets.

Flag overrides use the `FlagStore`'s `replace` semantics to change a known
flag's default while preserving allow/deny/rollout rules. They are labeled
process-local and temporary in the API and UI: a later reload or restart may
restore the configured source, and the panel never writes to the source file.
Unknown flags, extra body fields, and non-JSON bodies are rejected.

Mutation failures return static machine-readable bodies such as
`{"error":{"code":"origin_rejected","message":"mutation requests must be same-origin"}}`.
Store, provider, and signing details are never echoed to the browser.

## Route coverage

- Typed HTTP routes show input, body, streaming-input, response, and WebSocket
  message schemas when present.
- Raw routes are listed with their method/path metadata and tested through the
  raw request controls.
- Typed WebSocket routes show handshake input and JSON message contracts and
  provide a same-origin JSON-text WebSocket tester.
- Per-route contract-lowering errors are shown as warnings while the rest of the
  catalog remains available.

## Deferred features

Trace dashboards, standalone CLI hosting, and a server-side request-log storage
layer remain follow-ups. Applying migrations, audit export/retention, webhook
retention, delivery payload inspection, and editing flag source files are
intentionally outside the panel. The panel continues to have no server-side
request proxy.
