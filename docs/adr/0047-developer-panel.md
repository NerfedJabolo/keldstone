# ADR 0047: Embedded developer panel

- Status: Accepted
- Scope: Optional `keldstone-panel` companion crate

## Decisions

1. The developer panel is an optional companion crate, `keldstone-panel`, rather
   than a core feature. It depends on `keldstone` with default features disabled
   and adds no dependencies to the default `keldstone` graph.
2. The first delivery is embedded in the application and mounted explicitly
   after route registration:
   `Panel::new().mount(&mut app, "/_keldstone")?`. A standalone
   `keldstone panel` host and broader operational dashboards are deferred.
3. `Panel::mount` snapshots the existing `App::route_catalog()`, manifest v5
   export, and (when the `openapi` panel feature is enabled) OpenAPI export.
   Panel routes are registered after that snapshot and therefore do not list
   themselves. The panel is not a dynamic registry and must be mounted last.
4. The panel serves only embedded HTML, CSS, and plain ES-module JavaScript.
   No npm build step is required to use the panel, and all assets are
   allowlisted from an embedded table rather than read from the filesystem.
5. The browser executes requests against real application routes same-origin.
   The panel never provides a server-side proxy, preserving normal cookies,
   sessions, CSRF, and middleware behavior and avoiding an SSRF surface.
6. Access is loopback-only by default; unknown peer addresses are denied.
   `.allow_remote()` is an explicit opt-in and `.authorize(...)` can inspect the
   raw request and middleware extensions. The loopback restriction is not a
   substitute for application authorization when a local reverse proxy can
   expose the path.
7. Panel responses set no-store, nosniff, and the recommended CSP. Because
   global `SecurityHeaders` middleware can replace that CSP with its stricter
   default, the recommended policy is exported as `RECOMMENDED_CSP` and
   documented for security-header users.
8. The initial UI supports route/schema exploration, typed and raw HTTP
   requests, JSON/URL-encoded/multipart bodies, typed request streaming where
   supported by the browser, SSE/NDJSON/byte response streaming, curl/fetch
   snippets, and manifest v5/OpenAPI downloads. WebSocket testing, request
   history/persistence, operational logs/metrics, job-admin views, and CLI
   hosting are follow-ups.
9. No application state, request values, environment data, or secrets are
   exposed by panel endpoints or embedded assets. Route metadata is rendered
   with DOM text APIs rather than HTML injection.

## Consequences

- Keldstone gains a dev-only API explorer without growing the core default
  dependency graph.
- Route catalog/export metadata becomes a consumer-facing panel contract; its
  existing deterministic JSON shape remains the source of truth.
- Panel users must mount the panel last and configure a CSP when they enable
  the core security-header middleware.
