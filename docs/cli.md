# Rustify CLI

The `rustify` binary lives in the `rustify-cli` crate and depends only on
`serde_json` plus the standard library.

```sh
cargo install rustify-cli

# or from this repository
cargo run -p rustify-cli -- --help
```

## Create a project

```sh
rustify new my-api
rustify new my-site --template web
rustify new my-app --template full
```

The `api` template creates a typed JSON route with OpenAPI metadata and an
exporter. The `web` template adds a static `public/` site, health endpoints,
and a typed status API. The `full` template adds SQLx SQLite, a migration,
Askama rendering, a page route, and a typed users API. All templates include:

- `Cargo.toml` using `rustify` with the opt-in `batteries` feature;
- `src/lib.rs` with an app builder (the full template takes a SQLx database);
- `src/main.rs` with `ServerConfig`, graceful shutdown, and `RUSTIFY_ADDR`;
- `src/bin/export.rs` exporting manifest v2 by default and supporting `--manifest-v3`, `--manifest-v4`, `--manifest-v5`, and `--openapi`;
- `README.md`, `.gitignore`, `.dockerignore`, and a multi-stage `Dockerfile`.

The full template runs its demo migration and seed row at startup and defaults
to an in-memory SQLite database. Set `DATABASE_URL` for a persistent SQLite
file; production deployments should run migrations as a separate step.

`rustify new` refuses to overwrite an existing target directory. `JsonSchema`
derives need `schemars` in the generated project, which the templates include.

## Develop

```sh
rustify dev
rustify dev --bin my-api
rustify dev -- --some-app-argument
```

`rustify dev` runs `cargo run` in the current project and forwards application
arguments after `--`. It is not a file watcher; use `cargo watch -x run` (or
your editor's watcher) when live reload is desired.

## Routes and OpenAPI

```sh
rustify routes
rustify routes contract-manifest.json
rustify openapi
rustify openapi --out openapi.json
```

`routes` accepts contract manifest version 1 or 2, or an OpenAPI 3.1 document,
and prints a method/path/operation/summary table. `openapi` validates an
OpenAPI 3.1 document and writes deterministic pretty JSON; `--out -` writes to
stdout.

Without an explicit input, the CLI first uses the project convention
`src/bin/export.rs`:

```sh
cargo run --quiet --bin export -- --manifest
cargo run --quiet --bin export -- --openapi
```

The generated starter exporter implements those flags (plus `--manifest-v3`,
`--manifest-v4`, and `--manifest-v5`).
If no exporter exists,
the CLI falls back to `contract-manifest.json` (and `openapi.json` for routes)
in the current directory.

## Generate a TypeScript client

```sh
rustify client contract-manifest.json client.ts
rustify client --manifest-v3 client.ts
rustify client --manifest-v5 client.ts
rustify client client.ts
rustify client
```

With no manifest, the CLI exports one through the project's export bin or uses
`contract-manifest.json`; pass `--manifest-v3` for multipart file fields,
`--manifest-v4` for response-stream metadata, or `--manifest-v5` for WebSocket
and typed streaming-request metadata. With no output path, the generator writes
to stdout.
The generator is resolved in this order:

1. `RUSTIFY_CLIENT_GEN` (executable path);
2. local `node_modules/.bin/rustify-client-gen`;
3. repository `packages/client/dist/cli.js` through `node`;
4. `rustify-client-gen` on `PATH`.

The CLI only wraps the existing Node generator; see the
[client guide](client.md). The generator accepts manifest versions 1 through 5;
starter exporters emit v2 by default, including header/cookie metadata and
client-side constraint checks, and v3/v4/v5 through the corresponding flags for
multipart, response-stream, and WebSocket/streaming-request metadata. The
`--manifest`/`--manifest-v3`/`--manifest-v4`/`--manifest-v5`/`--openapi` export convention is
unchanged otherwise.

## Limitations

- `dev` is `cargo run`, not a watcher or process supervisor.
- `routes`/`openapi`/`client` rely on either an explicit file or the documented
  `src/bin/export.rs` convention.
- Starter projects use published crate versions and therefore need normal
  Cargo registry access.
- Client generation requires Node.js and the `rustify-client` package's CLI.
- The full starter's in-memory SQLite default is for local development; set
  `DATABASE_URL` and use an external migration step for production.
