# rustify-framework-cli

The `rustify` developer CLI: project scaffolding, the dev rebuild/restart loop,
route and contract inspection, API artifact export, TypeScript client
generation, code generators, and CI check composition.

This is a binary-only crate (`rustify`) that depends only on `serde_json` and
the standard library. It wraps the separate Node.js client generator; it is not
the Node adapter and does not implement a runtime.

## Installation

```sh
cargo install rustify-framework-cli
rustify --help
```

From a workspace checkout, use `cargo run -p rustify-framework-cli -- --help` or the
`rustify` binary directly. There are no Cargo features.

## Quick start

```sh
rustify new my-api                 # api template
rustify new my-site --template web
rustify new my-app --template full --with-auth-ui
rustify new my-stack --template stack --with sqlx,lifecycle

cd my-api
rustify dev
```

`new` refuses to overwrite an existing target directory. Available templates
are `api` (typed JSON route and exporter), `web` (static site, health endpoints,
typed status API), `full` (SQLx SQLite, migration, Askama page, typed users
API), `stack` (typed `AppContext` with SQLx/jobs/mail/storage wiring), and
`fullstack` (the stack plus a Vite/TypeScript frontend).

The canonical battery flag is `--with <name>[,<name>...]` with the names
`panel`, `auth-ui`, `jobs`, `mail`, `storage`, `flags`, `tenancy`, `webhook`,
`telemetry`, `sqlx`, and `lifecycle`. Each template accepts a documented
subset and unsupported combinations fail before files are written.
`--with-panel` and `--with-auth-ui` remain compatibility aliases.
`--with-panel` mounts the loopback developer panel in debug builds only;
`--with-auth-ui` adds the optional embedded account pages to the full starter.

## Command groups

- **Run and inspect**
  - `rustify dev [--bin <name>] [--no-watch] [--frontend|--no-frontend] [-- <app args>]`
    watches the documented project inputs, rebuilds, and restarts. It uses
    polling, not native filesystem notifications; with `frontend/package.json`
    it starts one Vite/frontend sidecar; in the fullstack template Vite proxies
    `/api` and `/_rustify` to the Rust server.
  - `rustify routes`, `rustify openapi [input] [--out file]`,
    `rustify asyncapi`, `rustify explain`, and `rustify doctor` inspect or
    validate project contracts and environment/doctor checks.
- **Artifacts and checks**
  - `rustify client` generates or checks a TypeScript client from a contract
    manifest (v1–v6). `--check` requires an output path and fails when the file
    is stale; `--watch` requires an output path and cannot be combined with
    `--check`.
  - `rustify contract diff --base old.json --head new.json [--fail-on-breaking]`
    compares OpenAPI 3.1 documents or same-family manifests.
  - `rustify check` composes formatting, clippy, tests, optional client drift,
    contract diff, DB status, and production doctor checks.
- **Generate and delegate**
  - `rustify generate <route|resource|job|mailer|test|migration|deployment> <name>`
    creates app-owned skeletons; `migration --down` writes reversible SQLx
    files. `resource --crud` and `--admin` target stack/fullstack projects with
    SQLite; generated admin pages still require your auth.
  - `rustify db ...` and `rustify jobs ...` delegate to the project's
    `src/bin/db.rs` and `src/bin/jobs.rs` binaries.
  - `rustify upgrade [--check|--apply]` checks/applies small generated-file
    migrations; apply writes a `.bak` (or numbered) copy first.

When `routes`, `openapi`, `client`, or `explain` has no explicit input, the CLI
uses a project `src/bin/export.rs` exporter convention (manifest v1–v6,
catalog, or OpenAPI), then falls back to `contract-manifest.json` (and
`openapi.json` for routes). Starter exporters emit manifest v2 by default.

## Guarantees and limits

- `rustify routes`/`openapi`/`client`/`explain` rely on an explicit file or the
  documented exporter convention. There is no route discovery by compiling
  arbitrary application code.
- **TypeScript client generation requires Node.js and the `rustify-client`
  package's generator.** The CLI resolves the generator from
  `RUSTIFY_CLIENT_GEN`, then local `node_modules/.bin/rustify-client-gen`, then
  the workspace `packages/client` distribution, then `PATH`. The CLI itself is
  Rust-only and builds without Node, but `rustify client` needs Node at
  runtime. Rust client generation is the separate `rustify-client-gen` crate.
- `dev` polls a fixed list of project inputs (sources, manifests, migrations,
  templates, configuration, and `.cargo/`) and restarts the selected binary; it
  does not watch arbitrary sibling crates, remote filesystems, or environment
  values. Frontend detection needs local Node and a package manager.
- Generated starters use published crate versions and therefore require normal
  Cargo registry access. The full starter's default in-memory SQLite database
  is for local development; set `DATABASE_URL` and run migrations separately
  for production.
- `rustify new` never merges into or overwrites an existing target directory.
- Generated code is application-owned. In particular, protect any generated
  admin page with application authentication before exposure.

## Documentation

- [Rustify CLI guide](../../docs/cli.md) — full command reference.
- [Rust framework guide](../../docs/framework.md) — contracts, manifests, and
  starter concepts.
- [Cookbook](../../docs/cookbook.md) and
  [deployment guide](../../docs/deployment.md).
- [Batteries and feature reference](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates and packages

- [`rustify-client-gen`](../rustify-client-gen) — Rust-native client generator.
- [`rustify`](../rustify) — framework consumed by generated starters.
- [`rustify-client`](../../packages/client/README.md) — TypeScript runtime and
  generator used by `rustify client`.
- [`rustify-panel`](../rustify-panel) — optional debug panel added by
  `--with-panel`.
