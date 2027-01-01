# keldstone-cli

The `keldstone` developer CLI: project scaffolding, the dev rebuild/restart loop,
route and contract inspection, API artifact export, TypeScript client
generation, code generators, and CI check composition.

This is a binary-only crate (`keldstone`) that depends on `serde_json`,
`toml_edit`, `keldstone-core` for the shared route-pattern parser, and the
standard library. It wraps the separate Node.js client generator; it is not
the Node adapter and does not implement a runtime. The
`.env` parser used by `dev` is internal to the CLI and is not part of
`keldstone-config` or production startup.

## Installation

```sh
cargo install keldstone-cli
keldstone --help
```

From a workspace checkout, use `cargo run -p keldstone-cli -- --help` or the
`keldstone` binary directly. There are no Cargo features.

## Quick start

```sh
keldstone new my-api                 # api template
keldstone new my-site --template web
keldstone new my-app --template full --with-auth-ui
keldstone new my-stack --template stack --with sqlx,lifecycle
keldstone new my-b2b --template stack --with orgs,auth-saml,scim
keldstone new --wizard               # interactive name/template/battery prompts

cd my-api
keldstone add auth-session --dry-run
keldstone add auth-session
keldstone dev
```

`new` refuses to overwrite an existing target directory. Available templates
are `api` (typed JSON route and exporter), `web` (static site, health endpoints,
typed status API), `full` (SQLx SQLite, migration, Askama page, typed users
API), `stack` (typed `AppContext` with SQLx/jobs/mail/storage wiring), and
`fullstack` (the stack plus a Vite/TypeScript frontend).

The canonical battery flag is `--with <name>[,<name>...]` with the names
`panel`, `auth-ui`, `jobs`, `mail`, `storage`, `flags`, `tenancy`, `webhook`,
`telemetry`, `sqlx`, `lifecycle`, `orgs`, `auth-session`, `auth-sqlx`,
`auth-saml`, `auth-sso`, `scim`, `audit`, and `webhooks`. Each template accepts
a documented subset and unsupported combinations fail before files are written.
Missing prerequisites are added automatically. `--with-panel` and
`--with-auth-ui` remain compatibility aliases. `--with-panel` enables the
loopback developer panel in debug builds only; `api`, `web`, `full`, and
`fullstack` add the direct `keldstone-panel` dependency, while the `stack`
starter already ships the panel through `keldstone-stack`'s `panel` feature and
mounts it via `AppContext::mount_panel`. `--with-auth-ui` adds the optional
embedded account pages to the full starter.

Generated projects carry `[package.metadata.keldstone]` metadata
(`template`, `batteries`, `version`) and `// keldstone:battery-*` marker regions.
`keldstone add <battery>...` uses them to update dependencies, battery metadata,
and generated wiring; it is idempotent, supports `--dry-run`, rejects
incompatible batteries, and refuses to edit a project that lacks the markers
rather than guessing at user code. Batteries that own fixed SQL tables add the
corresponding `setup_*` calls to startup and point at the migration generator
for production schema ownership.

## Command groups

- **Run and inspect**
  - `keldstone dev [--bin <name>] [--no-watch] [--frontend|--no-frontend] [--env-file <path>] [-- <app args>]`
    watches the documented project inputs, rebuilds, and restarts. It loads
    `.env` for the spawned application (process environment wins), supports an
    explicit `--env-file`, and is the only CLI command that loads dotenv. It
    uses polling, not native filesystem notifications; with
    `frontend/package.json` it starts one Vite/frontend sidecar; in the fullstack
    template Vite proxies `/api` and `/_keldstone` to the Rust server.
  - `keldstone routes`, `keldstone openapi [input] [--out file]`,
    `keldstone asyncapi`, `keldstone explain`, and `keldstone doctor` inspect or
    validate project contracts and environment/doctor checks.
- **Artifacts and checks**
  - `keldstone client` generates or checks a TypeScript client from a contract
    manifest (v1–v6). `--check` requires an output path and fails when the file
    is stale; `--watch` requires an output path and cannot be combined with
    `--check`.
  - `keldstone contract diff --base old.json --head new.json [--fail-on-breaking]`
    compares OpenAPI 3.1 documents or same-family manifests.
  - `keldstone check` composes formatting, clippy, tests, optional client drift,
    contract diff, DB status, and production doctor checks.
- **Generate and delegate**
  - `keldstone add <battery>... [--dry-run]` enables batteries in a generated
    project through its metadata and marker regions.
  - `keldstone generate <route|resource|job|mailer|test|migration|deployment> <name>`
    creates app-owned skeletons; `migration --down` writes reversible SQLx
    files. Derived snake_case/PascalCase identifiers are validated for
    keywords, empty or digit-leading forms, and resource type collisions;
    migration prefixes stay monotonic across same-second runs. SQLx 0.9 accepts
    simple and reversible migrations side by side, so `--down` works in stock
    starters.
    `resource --crud` and `--admin` target stack/fullstack projects with
    SQLite; generated admin pages still require your auth.
  - `keldstone db ...` and `keldstone jobs ...` delegate to the project's
    `src/bin/db.rs` and `src/bin/jobs.rs` binaries.
  - `keldstone upgrade [--check|--apply]` checks/applies small generated-file
    migrations; apply writes a `.bak` (or numbered) copy first.

When `routes`, `openapi`, `client`, or `explain` has no explicit input, the CLI
uses a project `src/bin/export.rs` exporter convention (manifest v1–v6,
catalog, or OpenAPI), then falls back to `contract-manifest.json` (and
`openapi.json` for routes). Starter exporters emit manifest v2 by default.

## Guarantees and limits

- `keldstone routes`/`openapi`/`client`/`explain` rely on an explicit file or the
  documented exporter convention. There is no route discovery by compiling
  arbitrary application code.
- **TypeScript client generation requires Node.js and the `keldstone-client`
  package's generator.** The CLI resolves the generator from
  `KELDSTONE_CLIENT_GEN`, then local `node_modules/.bin/keldstone-client-gen`, then
  the workspace `packages/client` distribution, then `PATH`. The CLI itself is
  Rust-only and builds without Node, but `keldstone client` needs Node at
  runtime. Rust client generation is the separate `keldstone-client-gen` crate.
- `dev` polls a fixed list of project inputs (sources, manifests, migrations,
  templates, configuration, and `.cargo/`) and restarts the selected binary; it
  does not watch arbitrary sibling crates, remote filesystems, or environment
  values. Frontend detection needs local Node and a package manager.
- Generated starters use published crate versions and therefore require normal
  Cargo registry access. The full starter's default in-memory SQLite database
  is for local development; set `DATABASE_URL` and run migrations separately
  for production.
- `keldstone new` never merges into or overwrites an existing target directory;
  `--wizard` requires an interactive terminal.
- `keldstone add` only edits generated projects with the Keldstone metadata and
  marker regions. It does not recognize or rewrite arbitrary Cargo projects.
- Generated code is application-owned. In particular, protect any generated
  admin page with application authentication before exposure.

## Documentation

- [Keldstone CLI guide](../../docs/cli.md) — full command reference.
- [Rust framework guide](../../docs/framework.md) — contracts, manifests, and
  starter concepts.
- [Cookbook](../../docs/cookbook.md) and
  [deployment guide](../../docs/deployment.md).
- [Batteries and feature reference](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates and packages

- [`keldstone-client-gen`](../keldstone-client-gen) — Rust-native client generator.
- [`keldstone`](../keldstone) — framework consumed by generated starters.
- [`keldstone-client`](../../packages/client/README.md) — TypeScript runtime and
  generator used by `keldstone client`.
- [`keldstone-panel`](../keldstone-panel) — optional debug panel enabled by
  `--with-panel` (direct dependency for `api`/`web`/`full`/`fullstack`; `stack`
  uses `keldstone-stack`'s `panel` feature).
