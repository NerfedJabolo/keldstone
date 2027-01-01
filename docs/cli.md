# Keldstone CLI

The `keldstone` binary lives in the `keldstone-cli` crate and depends only on
`serde_json`, `toml_edit`, `keldstone-core` (for the shared route-pattern
parser), and the standard library.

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
keldstone new my-b2b-app --template stack --with orgs,auth-saml,scim
keldstone new --wizard
```

Project names must form a valid Rust crate identifier after `-` is replaced
with `_`. Rust strict and reserved keywords (for example `match`, `type`,
`self`, `async`, or `gen`) are rejected before any files are written; ordinary
names such as `matchbox` remain valid.

The `api` template creates a typed JSON route with OpenAPI metadata and an
exporter. The `web` template adds a static `public/` site, health endpoints,
and a typed status API. The `full` template adds SQLx SQLite, a migration,
Askama rendering, a page route, and a typed users API. All templates include:

- `Cargo.toml` using `keldstone` with the opt-in `batteries` feature and explicit
  `[package.metadata.keldstone]` metadata (`template`, `batteries`, `version`);
- `src/lib.rs` with an app builder (the full template takes a SQLx database);
- `src/main.rs` with `ServerConfig`, graceful shutdown, and `KELDSTONE_ADDR`;
- `src/bin/export.rs` exporting manifest v2 by default and supporting `--manifest-v3`, `--manifest-v4`, `--manifest-v5`, `--manifest-v6`, `--catalog`, and `--openapi`;
- `README.md`, `.gitignore`, `.dockerignore`, and a multi-stage `Dockerfile`.

Generated manifests and source files also contain `// keldstone:battery-*`
marker regions and manifest dependency markers. `keldstone add` edits only
those marked regions; do not remove the markers from a project you intend to
extend with `keldstone add`.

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
`telemetry`, `sqlx`, `lifecycle`, `orgs`, `auth-session`, `auth-sqlx`,
`auth-saml`, `auth-sso`, `scim`, `audit`, and `webhooks`. Missing prerequisites
are enabled automatically: `orgs` also enables `auth-session` and `auth-sqlx`,
`auth-saml`/`auth-sso`/`scim` also enable `auth-session`, `auth-sqlx`, and
`orgs`, `webhooks` also enables `jobs`, and `auth-ui` also enables
`auth-session`. Unsupported combinations fail before writing files.

Template compatibility:

- `api`, `web`: `panel`, `auth-session`.
- `full`: `panel`, `auth-ui`, `jobs`, `mail`, `sqlx`, `auth-session`,
  `auth-sqlx`, `orgs`, `auth-saml`, `auth-sso`, `scim`, `audit`, `webhooks`.
- `stack`, `fullstack`: `panel`, `jobs`, `mail`, `storage`, `flags`, `tenancy`,
  `webhook`, `telemetry`, `sqlx`, `lifecycle`, `auth-session`, `auth-sqlx`,
  `orgs`, `auth-saml`, `auth-sso`, `scim`, `audit`, `webhooks`.

The `stack` and `fullstack` templates support the SQLx-backed org, SSO, SAML,
SCIM, audit, and outbound webhook batteries. The `full` template already has
auth-session/auth-sqlx and SQLx; its org/SSO/SAML/SCIM/audit/webhooks wiring
builds on that baseline. `api`/`web` are intentionally limited to the lightweight
panel and auth-session batteries. `auth-ui` remains specific to `full`.

Generated `auth-session` wiring reads `KELDSTONE_SESSION_KEY` (at least 64 ASCII
bytes; development builds have a clearly marked fallback) and automatically
uses secure cookies in release builds. Generated SSO wiring reads
`KELDSTONE_SSO_SECRET_KEY` (exactly 32 ASCII bytes; development fallback).
Set production values from a secret manager and replace the in-memory session
store where the starter uses one. The generated auth routes use JSON requests
and default SameSite cookies; add `Csrf` for browser form mutations.

Pass `--wizard` (or `--interactive`) to `keldstone new` to prompt for the project
name, template, and compatible battery list. The wizard requires an interactive
terminal; with redirected stdin it fails cleanly and changes nothing. You can
still supply positional/flag defaults to prefill the prompts.

`keldstone new` refuses to overwrite an existing target directory. `JsonSchema`
derives need `schemars` in the generated project, which the templates include.

Pass `--with-panel` to enable the developer panel. The `api`, `web`, `full`, and
`fullstack` starters add the optional `keldstone-panel` dependency directly; the
`stack` starter already enables the panel through `keldstone-stack`'s `panel`
feature and mounts it via `AppContext::mount_panel`, so selecting `panel` there
does not add a separate direct dependency. Debug builds mount the panel at
`/_keldstone/` in `main` and print its URL; release builds do not mount it. The
generated `src/lib.rs` remains unchanged so export and test binaries do not
include panel routes.

## Add a battery to a generated project

```sh
cd my-stack
keldstone add audit
keldstone add orgs --dry-run
keldstone add orgs
```

`keldstone add <battery>...` reads the template and current battery list from
`[package.metadata.keldstone]`, resolves and adds any missing prerequisites,
updates `Cargo.toml` dependencies/features through `toml_edit` (preserving user
versions, path dependencies, and unrelated formatting), and refreshes only the
`// keldstone:battery-*` marker regions in generated source files. It is
idempotent: a second invocation for an enabled battery changes nothing and
reports that the battery is already enabled. `--dry-run` computes the same
changes and prints what would be updated without writing any file.

`add` refuses to guess at user code:

- a missing `[package.metadata.keldstone]` table, `template`, `batteries`, or
  `version` fails with instructions to restore the generated metadata;
- a missing `# keldstone:managed` / dependency marker in `Cargo.toml`, or a
  missing source marker region, fails with instructions to restore the marker
  or regenerate the starter;
- a battery that the project template does not support fails before writing
  files and lists the compatible batteries.

Battery wiring includes schema setup calls in the generated startup when a
battery owns fixed tables (`auth-sqlx`, `orgs`, `auth-saml`, `auth-sso`, `scim`,
`audit`, and outbound `webhooks`). The command prints the exact setup helpers it
added and reminds you to move the DDL into SQLx migrations for production; it
never silently omits the schema. The migration generator can scaffold those
files with `keldstone generate migration <name> --companions <a,b> --dialect
sqlite`. Adding a database-backed battery to `fullstack` also switches its
generated `app`/exporter to the SQLite database argument, adds the
`keldstone-sqlx`/`sqlx` wiring through the same marker regions, and ensures the
SQLx `db` binary and baseline migration exist.

## Develop

```sh
keldstone dev
keldstone dev --no-watch
keldstone dev --bin my-api
keldstone dev --no-frontend
keldstone dev --env-file .env.local
keldstone dev -- --some-app-argument
```

`keldstone dev` watches `src/`, `Cargo.toml`, `build.rs`, `config/`,
`templates/`, `migrations/`, and `.cargo/`, rebuilds on changes, and restarts
the application. It forwards application arguments after `--` and honors
`--bin`. Use `--no-watch` for the previous one-shot `cargo run` behavior.
Build errors keep the watcher alive for the next edit, and the current server
process is replaced rather than left running on the old port.

`keldstone dev` loads `.env` from the project directory for the spawned
application by default and accepts `--env-file <path>` for another file. A
missing automatic `.env` is ignored; an explicitly requested `--env-file` must
exist. Process environment variables always win over values from the file.
The parser supports `#` comments, blank lines, optional `export KEY=value`,
single-quoted literal values, double-quoted values with `\n`/`\r`/`\t`/`\"`/`\\`/`\$`
escapes, and trailing comments after values. `.env` loading is intentionally
dev-only: it is not added to `keldstone-config`, production startup, or any
other CLI command.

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
- `doctor` delegates to a project doctor binary when present; otherwise the
  built-in checks report an absent optional `config/default.toml` as a skipped,
  non-failing check while real failures (missing manifest, invalid
  `KELDSTONE_ADDR`, missing cargo, and production checks) still exit nonzero.
- `asyncapi` exports WebSocket and streaming HTTP routes as AsyncAPI 3 JSON.
- Manifest v6 adds per-route error and deprecation metadata. `--manifest-v6` is
  explicit; v1–v6 and the default v2 exporter remain compatible. Routes can
  declare `.deprecated()`/`.sunset(...)`; the framework emits
  `Deprecation`/`Sunset` headers and carries metadata into the catalog, OpenAPI,
  manifest v6, `explain`, and generated client docs.

The workspace also runs a recurring contract-safety sweep
(`cargo test -p keldstone-docs-examples --test contract_safety`). It discovers
public `*Router` types in workspace sources, requires each router to be covered
by an audit registry, and checks route catalogs, manifest v2-v6, OpenAPI 3.1,
AsyncAPI 3, Rust/Python client generation, and a combined app mounting every
exportable representative router against a checked-in route inventory. New
routers and typed routes require explicit registry/inventory updates. The
client package's test suite consumes checked-in manifest snapshots to cover
TypeScript generation. Passkey routes have typed contracts and participate in
manifest v2–v6 and TypeScript snapshots. Documented allowlisted gaps: OAuth and
SSO start/callback routes and SAML start/ACS/metadata routes have untyped
`Response` handlers and produce no manifest operations; SCIM routes are raw
handlers. See [limitations](limitations.md#rust-framework).

`keldstone generate` creates app-owned skeletons (`route`, `resource`, `job`,
`mailer`, `test`, `migration`, `deployment`). Route and default resource files
are added to a starter's `src/routes/mod.rs` registration markers when present;
other layouts still receive printed registration instructions. `keldstone generate
migration <name> --down` creates SQLx reversible `.up.sql`/`.down.sql` files.
Generator names are normalized to snake_case and PascalCase identifiers, and
both forms are validated before any files are written. Names that normalize to a
keyword (`type`, `match`, or `self_` becoming `Self`), an empty identifier (`_`),
or a digit-leading identifier (`_5` becoming `5`) are rejected with guidance.
Resource names whose generated type would collide with imports or prelude types
used by the generated module are also rejected (for example `json` becoming
`Json`, `result` becoming `Result`, or `id_input` becoming `IdInput`); ordinary
names such as `matchbox`, `items`, and `APIKey` remain valid.
`generate route --path` accepts a plain route pattern (`/`, static segments,
`{param}` and final `{*catchall}`) and rejects quotes, backslashes, whitespace,
control characters, `?`, `#`, non-ASCII bytes, and malformed or duplicate
parameters before writing, because the path is emitted into generated Rust
string literals and comments and must be accepted by the router. `generate deployment docker`
reads the package name (or `[package] default-run`) from `Cargo.toml` and copies
that executable to the image's standard `/usr/local/bin/app` entrypoint.

Scaffold-generated migration prefixes (`generate resource` and app-owned
`generate migration`) are strictly monotonic: the CLI uses the current Unix
timestamp or one greater than the highest existing numeric prefix, whichever is
larger, so same-second generations do not collide. Companion-schema migrations
use four-digit versions and continue from the highest existing numeric prefix
plus one (`0001` for an empty directory).

SQLx 0.9 accepts simple `*.sql` migrations and reversible
`*.up.sql`/`*.down.sql` pairs in the same directory; the runtime skips
`.down.sql` files when applying migrations. `generate migration <name> --down`
therefore works in stock `full` and `stack` starters next to their
`0001_init.sql`. Generated CRUD resources return `201 Created` on create and
`404 Not Found` for missing resources on get, update, and delete; generated admin
pages send `X-Content-Type-Options: nosniff`, `Cache-Control: no-store`,
`X-Frame-Options: DENY`, and a restrictive `Content-Security-Policy` (inline
script and same-origin fetch only; no framing or base-URI changes), and surface
failed create/delete requests, including network and parse failures, in the page
instead of silently ignoring them.
`keldstone db` delegates to a project
`src/bin/db.rs` binary, and `keldstone upgrade --check|--apply` reports/applies
small generated-file migrations. `keldstone new --with-auth-ui` adds the optional
embedded account UI to the full starter.

### Companion schema migrations

`generate migration` can also produce SQL for the fixed tables and indexes owned
by the SQLx-backed companions:

```sh
keldstone generate migration --companions auth,orgs,jobs,webhooks --dialect postgres --name companions
keldstone generate migration --companions sessions,idempotency,audit --dialect mysql --name companions --out migrations
keldstone generate migration --companions api_keys,auth-saml,sso,scim --dialect sqlite --name identity
```

`--companions` accepts a comma-separated list and may be repeated. Supported
batteries are `sessions`, `idempotency`, `auth`, `api-keys`, `lockout`, `totp`,
`orgs`, `jobs`, `webhooks`, `audit`, `saml`, `sso`, `scim`, `lease`, and
`presence`; the common aliases (`api_keys`, `organizations`, `auth-sqlx`,
`auth-saml`, `pubsub`, and crate names) are accepted. `lease` and `presence`
only have fixed PostgreSQL schemas; selecting them for SQLite or MySQL fails
instead of emitting unverified SQL. `--dialect` is required and must be
`sqlite`, `postgres`, or `mysql` (aliases include `sqlite3`, `postgresql`, and
`pg`); the CLI never guesses a default dialect. Use `--name <name>` or the
positional name. Output defaults to `migrations/`; `--out`, `--output`, and
`--out-dir` accept a directory or a `.sql` file path, and `--path` is an alias
for companion migrations. Existing migration files are never overwritten: a
directory target gets the highest existing numeric prefix plus one (`0001` for
an empty directory), and an explicit file target must not exist.

The generated file starts with a header naming the dialect, selected companions,
generator version, and inventory format. Executable statements are restricted to
idempotent `CREATE TABLE IF NOT EXISTS`, `CREATE INDEX IF NOT EXISTS`, and
`CREATE SEQUENCE IF NOT EXISTS` forms; the command writes the file and never
applies it or starts a database. Overlapping selections are deduplicated. The
file contents come from a checked-in inventory
generated from the companions' public schema declarations, with a drift test in
`keldstone-docs-examples`. MySQL cannot express standalone indexes with
`CREATE INDEX IF NOT EXISTS`; the audit indexes and webhook retention index are
rendered as comments for that dialect. Create them with the companion setup
helpers (`setup_audit_indexes`, `setup_retention_indexes`) or by hand. Companion
migrations are forward-only, so `--down` is rejected for this mode. The legacy
blank app-owned `generate migration <name>` scaffold still writes a simple
forward migration, which SQLx 0.9 can run alongside reversible migrations.

These companion migrations are fresh-schema DDL. They intentionally contain only
idempotent `CREATE TABLE`/`INDEX`/`SEQUENCE` statements, so additive upgrade
steps performed by companion setup helpers (for example jobs trace columns or
TOTP key-rotation columns) are not included. Applications upgrading an
existing database must run the relevant companion setup/migration helper or add
reviewed `ALTER` migrations separately; the generator never applies SQL.

### Local development services

`keldstone generate deployment dev-compose [--out <dir>]` (alias `devcompose`)
writes `compose.dev.yml`, `.env.example`, and `otel-collector.yaml` for
PostgreSQL, Redis, Mailpit, and an OpenTelemetry Collector. It only writes files
and never starts containers. Every published port binds to `127.0.0.1`, and the
environment example contains local placeholders rather than real credentials.
Existing target files are refused rather than overwritten. See the
[deployment guide](deployment.md#local-development-services) for details and
the manual startup workflow.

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
cargo run -p keldstone-client-gen -- \
  --input openapi.json --skip-unsupported --output-path src/api_client.rs
```

Rust output depends on `keldstone-http-client`, `serde`, and `serde_json`, not
Keldstone core or Node. Python output is a standalone standard-library-only
module (no pip dependency). Both support buffered JSON HTTP operations with
path/query/header parameters, declared errors, auth-header helpers, and base
URL configuration. Nullable query and header parameters are generated as
`Option<T>` and omitted when `None`. `--skip-unsupported` omits WebSocket,
streaming, multipart, and other unsupported operations instead of failing the
whole mixed document; the default remains strict.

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
