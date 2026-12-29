# ADR 0049: Developer workflow expansion

- Status: Accepted
- Scope: CLI, optional companions, contract metadata, testing, and diagnostics

## Context

The first developer-workflow slice added the CLI watcher, starter panel,
catalog-aware route output, and client drift checks. The next slice reduces
the remaining assembly and lifecycle work for beginners and experienced teams
without adding default dependencies to core `keldstone`.

## Decisions

1. **Explicit typed error contracts.** `ApiError`/`ApiError` derive attach
   Problem Details metadata explicitly through route `.errors::<E>()`; manifest
   v6 carries the additive error list while v1–v5 stay unchanged. Dynamic errors
   implement the trait manually.
2. **Diagnostics stay loopback-first.** `dev-errors` installs HTML 4xx/5xx
   diagnostics only for local HTML requests. Route metadata gains error,
   guard/layer, and related diagnostic fields; `keldstone explain` and
   `keldstone doctor --production` expose the metadata without exposing secrets.
3. **Contracts evolve visibly.** `keldstone contract diff` compares OpenAPI or
   manifest pairs with a conservative structural breaking-change subset;
   `keldstone check` composes format, clippy, tests, client drift, contract diff,
   DB, and production checks.
4. **Optional stack and testkit.** `keldstone-stack` provides a typed
   `AppContext` and service registry, while `keldstone-testkit` owns temporary
   directories, service replacement, and snapshot redaction patterns. Heavy
   companions remain feature-gated; core stays lean.
5. **Quicker onboarding.** The CLI adds app-owned generators for routes,
   resources, jobs, mailers, tests, migrations, and deployments; starter
   `--with-auth-ui` mounts an embedded account UI that calls the existing JSON
   auth routes. `keldstone-templates` gains Vite manifest/dev asset helpers.
6. **Team-scale helpers are separate crates.** `keldstone-tenancy`,
   `keldstone-flags`, `keldstone-webhook`, and `keldstone-telemetry` are optional and
   have no default runtime impact on `keldstone`.
7. **Upgrade infrastructure over unsafe codemods.** `keldstone upgrade` reports
   dependency/template state and applies only small, testable generated-file
   migrations, with `--check` as the safe CI mode.

## Follow-ups intentionally moved on

Several items below were completed in
[ADR 0050](0050-developer-workflow-follow-through.md); the list records the
original first-slice boundary.

Panel request history landed as a bounded in-memory summary; WebSocket testing,
persisted collections/environments, jobs/mail/metrics/trace views, and
request replay remain follow-ups. Multi-language SDKs, a Rust client generator,
offline vendor OpenAPI UI bundles, generated admin/back-office pages,
multi-tenant SQL scoping, live config reload, an outbox workflow engine, and
broad automatic upgrade codemods were not attempted in this wave. Route
deprecation/sunset response headers and versioned API lifecycle metadata,
client watch/Vite integration, secret-provider plugins, and a full-stack Vite
starter also remain follow-ups.

## Consequences

- New behavior is opt-in and independently versioned; `keldstone` still has only
  its original default dependency surface.
- Contract metadata grows additively (route catalog fields, manifest v6) rather
  than changing v1–v5 output.
- The CLI remains a thin orchestrator over project-owned exporter/DB/doctor
  binaries and Cargo commands.
