# ADR 0051: Battery composition and full-stack expansion

- Status: Accepted
- Scope: Battery-tier composition, Vite dev loop, panel runtime, auth flows,
  observability, config/stack runtime helpers, and CRUD/admin scaffolding

## Context

Keldstone's core stays a lean backend framework. Teams that need more can opt
into official batteries, and a full-stack composition is a template choice
rather than a core dependency commitment.

## Decisions

1. **Battery flags are explicit.** `keldstone new --with <battery>` composes
   supported batteries per template; existing `--with-panel` and
   `--with-auth-ui` flags remain aliases. Unsupported combinations fail clearly.
   `fullstack` uses `AppContext<()>` and the Vite dev server is a sidecar of
   `keldstone dev`, never a Rust request proxy.
2. **Panel runtime stays local and safe.** `Panel::with_request_log(capacity)`
   records bounded metadata only; the panel exposes request aggregates, saved
   header environments, and an optional read-only jobs view. No server-side
   request log storage or proxy is added.
3. **Auth flows use existing routers.** `AuthUi` renders configured OAuth
   provider links and calls `PasskeyRouter` ceremonies through browser WebAuthn;
   provider secrets and RP configuration remain application-owned.
4. **Observability is feature-gated.** `keldstone-telemetry` adds OTLP/HTTP
   metrics and logs beside traces. Jobs and optional mail instrumentation emit
   safe spans without message contents.
5. **Runtime helpers are explicit.** `ConfigHandle` keeps the last good config
   on reload failure; `ScopeLayer` creates per-request services with no global
   DI. Existing jobs transaction enqueue helpers are documented as the outbox
   pattern instead of adding a second outbox engine.
6. **Scaffolding is app-owned.** `resource --crud` targets stack/fullstack
   SQLite projects and writes list/get/create/update/delete routes plus a
   migration; `--admin` adds a simple HTML/JS page that must be protected by
   application auth. Generated files remain removable.

## Boundaries

Fake clocks, broad source-rewriting codemods, multi-language SDKs, vendored
third-party Swagger/ReDoc assets (the built-in self-contained OpenAPI viewer is
available), framework-owned Rust client generation, transparent external HTTP
interception, full workflow/outbox engines, trace panel dashboards,
and runtime Vite plugin integration remain deliberate follow-ups. Browser
WebAuthn/OAuth flows are operator-verified rather than CI-browser-tested.
