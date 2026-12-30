# Keldstone 1.2.0 release roadmap

- Status: 1.2.0 released 2026-12-30 (48 Rust crates at 1.2.0;
  `keldstone-client` remains 1.1.0 on npm)
- Scope: everyday ergonomics, onboarding, workbench, production operations, and
  project hygiene in one backward-compatible minor release
- MSRV: Rust 1.95
- Positioning: make the broad 1.x capability set pleasant to adopt and operate
  without adding speculative product crates

## Developer ergonomics

- `Ctx::into_parts()` and public `CtxParts` for borrow-free destructuring.
- Typed extension helpers (`Ctx::extension`, `require_ext`,
  `require_ext_or`, `require_ext_cloned`).
- Canonical `ProblemDetails` shorthand constructors.
- Case-insensitive header accessors on `TestResponse` and
  `keldstone-testkit::RecordedRequest`.
- WebSocket and SSE client helpers on `TestServer`.
- Typed NDJSON and CSV streaming response helpers.
- Allowlisted SQLx sort/filter policies for `Page` and `CursorPage` list
  endpoints.

## Onboarding and CLI

- `keldstone add <battery>` for generated projects, with battery metadata,
  marker regions, idempotency, dry-run, and a clear failure path for older
  projects.
- Interactive `keldstone new` wizard.
- `.env` loading in `keldstone dev` only.
- Companion migration generation with a generated inventory and drift guard:
  the schema source of truth remains the companion crates.
- A generated local development compose stack for PostgreSQL, Redis, Mailpit,
  and OTel Collector.

## Developer panel workbench

- Optional read-only webhook, audit, feature-flag, and migration views.
- Opt-in same-origin/CSRF-protected mutations for webhook redelivery and
  temporary flag overrides; mutations are disabled by default.

## Production operations

- Generic maintenance-task runner and a one-call `Housekeeping` bundle for the
  existing cleanup APIs.
- Typed large-export streaming helpers (NDJSON/CSV) with explicit after-header
  failure semantics.
- Allowlisted sort/filter helpers.
- Billing/subscription webhook ingestion and idempotent entitlement-sync recipe
  and compile-tested example; no provider SDK or billing companion crate.
- Dedicated-host HTTP/1.1 and HTTP/2 report procedure; shared-host results
  remain diagnostic.

## Documentation and project hygiene

- Searchable documentation site fed by the repository Markdown, a "Which crate
  do I use?" guide, and a middleware-ordering/placement cheatsheet.
- Community and security files (`CONTRIBUTING.md`, `SECURITY.md`,
  `CODE_OF_CONDUCT.md`, issue/PR templates), stability policy, dependency
  update automation, CI concurrency/cross-platform coverage, and documentation
  build warnings.

## Explicit limits

- No automatic schema setup or migration application from the CLI generator.
- No direct provider SDK or payments entitlement model in the framework.
- No billing companion crate in this release.
- No performance certification from a shared development host; published
  numbers require the dedicated-host protocol.
- Redis Cluster/Sentinel and other prior documented limitations remain outside
  this roadmap unless a later ADR changes them.
