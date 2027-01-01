# ADR 0018: Wave 5 batteries, CLI, and official integrations

- Status: Accepted (follow-up gaps addressed by ADR 0019)
- Date: 2026-12-26
- Scope: Post-M6 Wave 5
- Related: [ADR 0016](0016-wave3-openapi-metrics-and-docs.md), [ADR 0017](0017-wave4-streaming-uploads-and-websockets.md), [ADR 0019](0019-wave5-follow-up-hardening.md)

## Context

Waves 1–4 completed the framework surface. Wave 5 turns the opt-in features
into a developer workflow: one meta-feature for a complete application,
project scaffolding and export commands, and official integration crates for
SQLx and template engines. Heavy dependencies must remain opt-in and the
default Keldstone build must stay lean.

## Decisions

### `batteries` meta-feature

The Keldstone package adds a `batteries` feature enabling:

- static files, cookies, sessions, CSRF, auth, security, rate limiting, SSE;
- OpenAPI, metrics, health, OpenTelemetry;
- multipart and WebSocket;
- TLS and HTTP/2;
- validation and testing helpers.

The meta-feature is still opt-in. It is intended for starters and applications
that want the complete web surface; users who need a lean binary can continue
to enable individual features.

### CLI crate

`crates/keldstone-cli` builds a `keldstone` binary and depends on
`serde_json`, `keldstone-core` for shared route-pattern validation, plus the
standard library. Commands:

- `keldstone new <name> [--template api|web]` writes a starter project with a
  `src/lib.rs`, `src/main.rs`, `src/bin/export.rs`, README, `.gitignore`, and
  Dockerfile. The API starter has a typed JSON endpoint and documentation
  metadata; the web starter has a static site, health routes, and a typed
  status endpoint. Starter projects use the opt-in `batteries` feature and
  include `schemars` because the `JsonSchema` derive expands against that
  crate.
- `keldstone dev [--bin name] [-- <app args>]` runs `cargo run` and forwards
  application arguments. It does not add a file watcher in this wave.
- `keldstone routes [manifest.json]` prints a route table from contract manifest
  v1/v2 or an OpenAPI 3.1 document.
- `keldstone openapi [input.json] [--out openapi.json]` validates an OpenAPI 3.1
  document, formats it deterministically, and writes it (or stdout with
  `--out -`).
- `keldstone client [manifest.json] [output.ts]` delegates to the existing
  `keldstone-client-gen` Node generator. It resolves the generator from
  `KELDSTONE_CLIENT_GEN`, a local `node_modules/.bin/keldstone-client-gen`, a
  repository `packages/client/dist/cli.js`, or `PATH`.

When an input file is omitted, the CLI uses a project convention: if
`src/bin/export.rs` exists, it runs `cargo run --quiet --bin export -- --manifest`
or `--openapi`; otherwise it reads `contract-manifest.json`/`openapi.json`.
Generated starter projects include that exporter. `keldstone client` can also
write the exported manifest to a temporary file before invoking the generator.

The CLI does not modify or replace the TypeScript generator. The generated
client remains the existing manifest-v1 client pipeline.

### SQLx integration

`crates/keldstone-sqlx` is a separate opt-in crate with a generic
`Database<DB>` wrapper around `sqlx::Pool<DB>`:

- `new`, `pool`, `into_pool`, `close`, `begin`, and `ping` helpers;
- `Clone`, `Deref<Target = Pool<DB>>`, and `From<Pool<DB>>`;
- `DbError` wrapping `sqlx::Error` and implementing `IntoResponse` as a safe
  500 Problem Details response that does not expose SQL details to clients.

The crate does not choose a driver by default. A `sqlite` feature enables the
SQLite driver for the example and tests; applications enable their SQLx
drivers through normal Cargo feature unification. Pool lifecycle, migrations,
and transaction policy remain application-owned.

### Template integrations

`crates/keldstone-templates` provides optional engine wrappers:

- `askama`: `Askama<T>` wraps a compile-time `askama::Template` and implements
  `IntoResponse` as HTML.
- `minijinja`: `Templates` wraps a MiniJinja environment, accepts static
  template names/sources, and renders serializable contexts into
  `keldstone::Html<String>`.
- Both map rendering failures to a safe 500 Problem Details response through
  `TemplateError`.

Template loading/reloading policy and asset pipelines remain application
responsibilities.

### Cookbook and deployment examples

Documentation adds a cookbook and deployment guide covering the CLI,
streaming uploads, WebSockets, SQLx, templates, reverse-proxy/security
boundaries, Docker, and process service examples. Starter templates include a
multi-stage `Dockerfile`. No deployment-specific infrastructure is added to
the framework runtime.

## Consequences

- The default dependency graph and request path remain unchanged; `batteries`,
  the CLI, SQLx, and template integrations are opt-in.
- The CLI is intentionally small and convention-based; `dev` is `cargo run`,
  not a watcher, and export commands expect either an explicit file or the
  documented export-bin convention.
- SQLx and template crates are thin official integrations, not ORM or asset
  pipeline frameworks. Applications retain driver, migration, pool, template
  loading, and caching policy.
- Starter projects reference the published `1.0.0` crate versions and require
  the user's normal Cargo registry access.
- Node/TypeScript packages and client generation behavior are unchanged.
- No performance claim is added.
