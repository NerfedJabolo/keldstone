# Keldstone CLI

The `keldstone` binary lives in the `keldstone-cli` crate and depends only on
`serde_json` plus the standard library.

```sh
cargo install keldstone-cli

# or from this repository
cargo run -p keldstone-cli -- --help
```

## Create a project

```sh
keldstone new my-api
keldstone new my-site --template web
keldstone new my-app --template full
keldstone new my-stack --template stack
keldstone new my-web-app --template fullstack
keldstone new my-auth-app --template full --with-auth-ui
keldstone new my-api-panel --with-panel
keldstone new my-composed --template fullstack --with panel,jobs,flags,sqlx
```

The `api` template creates a typed JSON route with OpenAPI metadata and an
exporter. The `web` template adds a static `public/` site, health endpoints,
and a typed status API. The `full` template adds SQLx SQLite, a migration,
Askama rendering, a page route, and a typed users API. All templates include:

- `Cargo.toml` using `keldstone` with the opt-in `batteries` feature;
- `src/lib.rs` with an app builder (the full template takes a SQLx database);
- `src/main.rs` with `ServerConfig`, graceful shutdown, and `KELDSTONE_ADDR`;
- `src/bin/export.rs` exporting manifest v2 by default and supporting `--manifest-v3`, `--manifest-v4`, `--manifest-v5`, `--manifest-v6`, `--catalog`, and `--openapi`;
- `README.md`, `.gitignore`, `.dockerignore`, and a multi-stage `Dockerfile`.

The full template runs its demo migration and seed row at startup and defaults
to an in-memory SQLite database. Set `DATABASE_URL` for a persistent SQLite
file; production deployments should run migrations as a separate step.

Generated stack/fullstack projects with SQLx include `src/bin/db.rs` and a
baseline migration. The `db` binary supports `migrate`, `status [--json]`,
`verify`, `rollback <version> --yes`, `seed`, and `reset --yes`; rollback
requires a down migration. The `lifecycle` battery wraps startup/shutdown in
`keldstone_stack::Lifecycle` and closes the stack SQLite pool on shutdown.

The `stack` template wires `AppContext<()>` with SQLx, in-memory jobs/mail/
storage helpers, and a debug developer panel. The `fullstack` template pairs
the web server with a Vite + TypeScript frontend under `frontend/`; Vite builds
into `public/`, and the frontend dev server proxies `/api` and `/_keldstone` to
the Rust server. `--with-auth-ui` adds the optional embedded account pages to
the full template.

Battery flags use the canonical `--with <name>` form (comma-separated names are
accepted) and keep `--with-panel` / `--with-auth-ui` as compatibility aliases:
`panel`, `auth-ui`, `jobs`, `mail`, `storage`, `flags`, `tenancy`, `webhook`,
`telemetry`, `sqlx`, and `lifecycle`. Supported combinations are validated per
template; `stack` supports
`panel,flags,tenancy,webhook,telemetry,sqlx,lifecycle`, and `fullstack`
supports `panel,jobs,mail,storage,flags,tenancy,webhook,telemetry,sqlx,lifecycle`.
Unsupported combinations fail before writing files.

`keldstone new` refuses to overwrite an existing target directory. `JsonSchema`
derives need `schemars` in the generated project, which the templates include.

Pass `--with-panel` to add the optional `keldstone-panel` companion crate. Debug
builds mount the panel at `/_keldstone/` in `main` and print its URL; release
builds do not mount it. The generated `src/lib.rs` remains unchanged so export
and test binaries do not include panel routes.

## Develop

```sh
keldstone dev
keldstone dev --no-watch
keldstone dev --bin my-api
keldstone dev --no-frontend
keldstone dev -- --some-app-argument
```

`keldstone dev` watches `src/`, `Cargo.toml`, `build.rs`, `config/`,
`templates/`, `migrations/`, and `.cargo/`, rebuilds on changes, and restarts
the application. It forwards application arguments after `--` and honors
`--bin`. Use `--no-watch` for the previous one-shot `cargo run` behavior.
Build errors keep the watcher alive for the next edit, and the current server
process is replaced rather than left running on the old port.

When `frontend/package.json` exists, `keldstone dev` also starts the frontend dev
server once for the session, detecting pnpm/yarn/bun/npm from lockfiles.
`--frontend` forces this and `--no-frontend` disables it. The sidecar is killed
when the dev command exits; a missing Node/package manager prints a warning and
leaves the Rust watcher running. The Rust process remains the API server and
Vite proxies `/api` and `/_keldstone` in the fullstack template.

## Routes and OpenAPI

```sh
keldstone routes
keldstone routes --catalog
keldstone routes contract-manifest.json
keldstone openapi
keldstone openapi --out openapi.json
```

`routes` accepts a route catalog, a contract manifest (v1–v6), or an OpenAPI
3.1 document. For a manifest or OpenAPI input the compact table keeps the
method/path/operation/summary columns. Catalog data adds route kind,
request-streaming state, and contract-error details; `--catalog` selects that
view explicitly when reading a manifest-shaped input. `openapi` validates an
OpenAPI 3.1 document and writes deterministic pretty JSON; `--out -` writes to
stdout.

Without an explicit input, `routes` and `asyncapi` use the project route
catalog. Other contract commands use the contract manifest. The CLI first uses
the project convention
`src/bin/export.rs`:

```sh
cargo run --quiet --bin export -- --manifest
cargo run --quiet --bin export -- --catalog
cargo run --quiet --bin export -- --openapi
```

The generated starter exporter implements those flags (plus `--manifest-v3`,
`--manifest-v4`, and `--manifest-v5`). `--catalog` finds `route-catalog.json`
before falling back to the manifest/OpenAPI files.
If no exporter exists,
the CLI falls back to `route-catalog.json` for `routes`/`asyncapi`,
`contract-manifest.json`, and `openapi.json` in the current directory.

`routes` and `asyncapi` are inspection/export commands: a schema-lowering error
on an unrelated REST route is shown as a contract issue or skipped, rather than
aborting route inspection. `asyncapi` still rejects a contract error on the
WebSocket or typed streaming routes it exports. Strict JavaScript-safe
contract validation remains on `keldstone client` and `keldstone check
--client`.

## Generate a TypeScript client

```sh
keldstone client contract-manifest.json client.ts
keldstone client --manifest-v3 client.ts
keldstone client --manifest-v5 client.ts
keldstone client --manifest-v6 client.ts
keldstone client --manifest-v6 --watch client.ts
keldstone client --check client.ts
keldstone client client.ts
keldstone client
```

With no manifest, the CLI exports one through the project's export bin or uses
`contract-manifest.json`; pass `--manifest-v3` for multipart file fields,
`--manifest-v4` for response-stream metadata, or `--manifest-v5` for WebSocket
and typed streaming-request metadata. `--manifest-v6` adds declared error and
deprecation metadata. With no output path, the generator writes to stdout.

`--check` requires an output path, regenerates the client into a temporary
file, and compares it byte-for-byte with the checked-in file without modifying
it. It exits nonzero when the file is missing, stale, or the generator fails.
Use this in CI:

```sh
keldstone client --manifest-v5 --check src/api-client.ts
keldstone client --manifest-v6 --watch src/api-client.ts
```

The generator is resolved in this order:

1. `KELDSTONE_CLIENT_GEN` (executable path);
2. local `node_modules/.bin/keldstone-client-gen`;
3. repository `packages/client/dist/cli.js` through `node`;
4. `keldstone-client-gen` on `PATH`.

The CLI only wraps the existing Node generator; see the
[client guide](client.md). The generator accepts manifest versions 1 through 6;
starter exporters emit v2 by default, including header/cookie metadata and
client-side constraint checks, and v3/v4/v5 through the corresponding flags for
multipart, response-stream, and WebSocket/streaming-request metadata. The
`--manifest`/`--manifest-v3`/`--manifest-v4`/`--manifest-v5`/`--catalog`/`--openapi` export convention is
unchanged otherwise.

### JavaScript-safe integer contracts

Manifest export and client generation require integers to be JavaScript
safe. The supported schema formats are `int8`, `uint8`, `int16`, `uint16`,
`int32`, `uint32`, `int53`, and `uint53`; `int64`, `uint64`, `usize`, and
unresolved integer formats fail client generation and full manifest export.

Use a 32-bit integer for HTTP DTOs where the range is sufficient, a
`SafeU53`/`SafeI53` wrapper for JavaScript-safe values up to 53 bits, or encode
larger identifiers and timestamps as strings. For an existing Rust field that
must stay wider internally—such as a database `i64` id or a Unix timestamp kept
as `u64`—declare the HTTP schema explicitly (starter templates already include
the `schemars` dependency):

```rust
#[derive(serde::Serialize, keldstone::JsonSchema)]
struct Item {
    #[schemars(with = "u32")]
    id: u64,
}
```

The Rust field and serialized numeric value remain unchanged; the generated
OpenAPI/manifest schema uses the safe 32-bit declaration. Application DTOs are
not rewritten automatically. If a route intentionally uses a wider integer,
`keldstone routes` and `keldstone asyncapi` can still inspect the application,
but `keldstone client` will reject the route until its schema is made
JavaScript-safe.

For values that genuinely need more than 32 bits, use the
`keldstone::SafeU53` or `keldstone::SafeI53` wrappers. They serialize as normal
JSON integers, reject values outside the JavaScript safe integer range, and
emit the `uint53`/`int53` schema formats consumed by every client generator:

```rust
use keldstone::{JsonSchema, SafeU53};

#[derive(serde::Serialize, serde::Deserialize, JsonSchema)]
struct Page {
    count: SafeU53,
}
```

`--watch` requires an output path and cannot be combined with `--check`. It
polls an explicit manifest, `contract-manifest.json`, or (when using the
exporter binary) the project inputs and regenerates the client when the source
changes. Manifest v6 clients additionally emit generated error-status aliases
and document deprecation/sunset metadata.

Framework helpers that expose wider counts, including
`keldstone-sqlx::Page::total`, keep their native `u64` storage but apply the
53-bit schema so generated clients accept them.

## Diagnostics and contract workflow

```sh
keldstone explain GET /users/{id} --json
keldstone contract diff --base old.json --head new.json --fail-on-breaking
keldstone check --client client.ts --base old.json --db --production
keldstone asyncapi contract-manifest-v5.json --out asyncapi.json
```

- `explain` reads the safe route catalog and prints a route's contract, declared
  error responses, guard/layer/route-scoped middleware labels, deprecation/sunset
  values, registration source when available, and matching suggestions.
- `contract diff` compares OpenAPI 3.1 documents or same-family manifests with
  a conservative breaking-change subset; use `--fail-on-breaking` in CI.
- `check` composes format, clippy, tests, optional client drift, contract diff,
  DB status, and production doctor checks.
- `asyncapi` exports WebSocket and streaming HTTP routes as AsyncAPI 3 JSON.
- Manifest v6 adds per-route error and deprecation metadata. `--manifest-v6` is
  explicit; v1–v5 and the default v2 exporter remain compatible. Routes can
  declare `.deprecated()`/`.sunset(...)`; the framework emits
  `Deprecation`/`Sunset` headers and carries metadata into the catalog, OpenAPI,
  manifest v6, `explain`, and generated client docs.

The workspace also runs a recurring contract-safety sweep
(`cargo test -p keldstone-docs-examples --test contract_safety`). It discovers
public `*Router` types in workspace sources, requires each router to be covered
by an audit registry, and checks route catalogs, manifest v6, OpenAPI 3.1,
AsyncAPI 3, and Rust/Python client generation against a checked-in route
inventory. New routers and typed routes require explicit registry/inventory
updates. Documented allowlisted gaps: passkey routes using `serde_json::Value`
fail manifest lowering; OAuth and SSO start/callback routes and SAML
start/ACS/metadata routes have untyped `Response` handlers and produce no
manifest operations; SCIM routes are raw handlers. See [limitations](limitations.md#rust-framework).

`keldstone generate` creates app-owned skeletons (`route`, `resource`, `job`,
`mailer`, `test`, `migration`, `deployment`). Route and default resource files
are added to a starter's `src/routes/mod.rs` registration markers when present;
other layouts still receive printed registration instructions. `keldstone generate
migration <name> --down` creates SQLx reversible `.up.sql`/`.down.sql` files.
`keldstone db` delegates to a project
`src/bin/db.rs` binary, and `keldstone upgrade --check|--apply` reports/applies
small generated-file migrations. `keldstone new --with-auth-ui` adds the optional
embedded account UI to the full starter.

`keldstone generate resource <name> --crud` targets stack/fullstack projects with
an `AppContext<()>` and SQLite service (select `--with sqlx` on fullstack). It writes a migration and list/get/
create/update/delete JSON routes, then registers them through the route
markers. `--admin` also generates an app-owned HTML admin page at
`/admin/<name>`; protect it with your application auth before exposing it.
Other layouts receive an error with guidance.

`keldstone upgrade --apply` writes a `.bak` (or numbered `.bak.N`) copy before
modifying a generated file.

## Generate a Rust or Python client

The separate `keldstone-client-gen` binary generates Rust (default) or Python
clients from manifest v6 or OpenAPI 3.1 JSON:

```sh
cargo run -p keldstone-client-gen -- \
  --input openapi.json --output-path src/api_client.rs
cargo run -p keldstone-client-gen -- \
  --input openapi.json --output-path src/api_client.rs --check
cargo run -p keldstone-client-gen -- \
  --input openapi.json --language python --output-path client.py
```

Rust output depends on `keldstone-http-client`, `serde`, and `serde_json`, not
Keldstone core or Node. Python output is a standalone standard-library-only
module (no pip dependency). Both support buffered JSON HTTP operations with
path/query/header parameters, declared errors, auth-header helpers, and base
URL configuration.

## Limitations

- `dev` watches the documented project inputs by polling; it does not watch
  arbitrary sibling crates, remote filesystems, or environment variables.
- `routes`/`openapi`/`client` rely on either an explicit file or the documented
  `src/bin/export.rs` convention.
- Starter projects use published crate versions and therefore need normal
  Cargo registry access.
- Client generation requires Node.js and the `keldstone-client` package's CLI.
- `client --watch` polls rather than using native filesystem notifications;
  `--check` and `--watch` cannot be combined.
- The full starter's in-memory SQLite default is for local development; set
  `DATABASE_URL` and use an external migration step for production.
