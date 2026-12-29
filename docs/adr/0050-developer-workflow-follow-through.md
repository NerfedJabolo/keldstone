# ADR 0050: Developer workflow follow-through

- Status: Accepted
- Scope: Completing the first-wave gaps left by ADR 0049

## Context

ADR 0049 landed an initial slice of the developer-experience roadmap and
explicitly deferred several pieces. This follow-through closes the parts that
fit the existing boundaries without adding default dependencies to `keldstone`.

## Decisions

1. **Diagnostics are a response stage.** `dev-errors` now runs after custom
   status handlers instead of replacing them, preserves custom HTML handlers,
   and records route registration source locations for the catalog and
   `keldstone explain`.
2. **Lifecycle metadata is explicit.** Route builders support `.deprecated()`
   and `.sunset(...)`, emit `Deprecation`/`Sunset` headers, and carry metadata
   through catalog, OpenAPI, manifest v6, explain output, and generated client
   docs. Generated clients also emit per-operation error-status unions.
3. **More starters, same lean core.** `stack` wires `AppContext` with SQLx,
   jobs, mail, storage, and panel helpers; `fullstack` pairs Keldstone with a
   Vite/TypeScript frontend. Starters remain separate from core dependencies.
4. **Test fixtures are typed services.** `keldstone-testkit` adds optional
   in-memory SQLite/migration and captured-mail fixtures, while `keldstone-stack`
   exposes memory jobs/mail/storage and SQLx convenience methods.
5. **The panel stays browser-local.** It gains a same-origin WebSocket JSON
   tester and explicit browser-local saved requests with a warning and clear
   control; no server-side storage or proxy is added.
6. **Client operation is watchable.** `keldstone client --watch` polls an explicit
   manifest, contract file, or exporter inputs and regenerates on change. It
   cannot be combined with `--check`.
7. **Operations helpers stay opt-in.** `keldstone-config` supports env/file/static/
   chain secret placeholder sources; `keldstone-sqlx` adds pagination helpers;
   `keldstone-telemetry` adds an optional OTLP/HTTP trace exporter; auth session
   emails include a small HTML body; `keldstone upgrade --apply` writes backups.

## Remaining boundaries

Panel saved environments, request-log/job/mail/metrics/trace dashboards, replay,
a full CRUD resource generator, fake
clocks, external HTTP replay, fault injection, OTLP metrics/logs, live config
reload, outbox/admin generation, passkey/OAuth account UI, a Rust client and
multi-language SDKs, offline OpenAPI UI bundles, and broad upgrade codemods are
still deliberate follow-ups.
