# Consumer acceptance fixtures

These fixtures are real downstream applications, not workspace members. They
exist to catch packaging, feature, re-export, and version-requirement mistakes
that in-workspace tests do not see: missing files in a `.crate`, a companion
crate's optional dependency pinning the wrong version, a feature that is not
forwarded through the facade, or a generated TypeScript client that no longer
matches the packaged Rust contract.

The fixtures are excluded from the root workspace and keep path dependencies
so they can be run directly during development. The acceptance gate does not
use those paths.

## Run the gate

```sh
bash scripts/test-consumers.sh
```

Prerequisites:

- Rust stable (the workspace MSRV/toolchain) and Python 3.11 or newer.
- Node.js 22 or newer and pnpm 11.28.5 for the TypeScript fixture. Run
  `pnpm install --frozen-lockfile` first.

The script accepts `--skip-ts`, `--offline`, and `--keep-tmp`. Run it with
`--help` for details.

The default command is the release gate; it needs the usual Cargo dependency
downloads on a cold cache. `--offline` additionally requires the Cargo
registry cache and index metadata for the dependency versions Cargo selects.
Keldstone crates themselves are never fetched from crates.io by this suite.

## What "packaged" means here

Every publishable workspace crate is packaged with
`cargo package --no-verify --locked --allow-dirty`. The gate then:

1. unpacks every `.crate` archive into a temporary directory;
2. checks the normalized package manifest: the package version must match the
   workspace version, internal dependencies must have no `path`, and every
   internal dependency requirement must name the current workspace version;
3. rewrites the unpacked manifests, in the temporary directory only, so their
   internal dependencies point at sibling unpacked crates;
4. copies each fixture, replaces its local dependency paths with the unpacked
   packaged crates, and runs the fixture tests from that temporary copy; and
5. uses the packaged fixture application to export a contract manifest,
   generate the TypeScript client with `packages/client`, typecheck the
   generated client and consumer program, and run the generated client against
   the real Rust server.

Fixture dependency requirements must match the current workspace version. The
gate reports an explicit error when a workspace version bump leaves a fixture
or an internal packaged dependency behind.

A temporary `[patch.crates-io]` overlay is passed to `cargo package` so that
pre-publication optional dependencies resolve to the workspace while Cargo
normalizes the archive manifests. The archives themselves still carry registry
version requirements; the validation step checks them.

The checked-in fixtures are not modified by the gate. `--allow-dirty` means the
gate packages the current worktree contents, including uncommitted changes;
release publication still belongs to the clean-tag release workflow.

## Fixtures

| Fixture | What it exercises |
| --- | --- |
| `beacon-like/` | Multi-crate SQLite application: `keldstone` batteries, `keldstone-stack`, auth session/SQLx stores, organizations, SQLx sessions/idempotency/readiness, jobs, inbound and outbound webhooks, audit, flags, HTTP client, testkit mock upstream, and the developer panel. |
| `pg-redis/` | PostgreSQL and Redis oriented application: SQLx/auth/orgs/webhooks/jobs schemas on PostgreSQL, Redis sessions/rate limits/login lockout/idempotency, Redis jobs, and a full auth/org app flow. |
| `fullstack-ts/` | Small Rust JSON API plus a TypeScript consumer. The script generates its client from the packaged Rust app, typechecks input/response types (including intentional `@ts-expect-error` cases), and runs the client against the real server. |

### beacon-like

This fixture is the broad release-gate consumer. Its tests cover:

- auth registration/login, login lockout wiring, organization creation,
  invitations and member acceptance;
- owner/member RBAC through `OrganizationContextLayer` and `OrgRoleGuard`;
- SQLx-backed idempotency replay, jobs/worker execution, audit queries, and
  flags;
- signed inbound webhook verification, timestamp tolerance, and replay
  rejection;
- outbound webhook dispatch through the SQLite webhook store, signed delivery
  to a loopback testkit upstream, and delivery status;
- health, readiness, metrics, OpenAPI, docs, and the loopback-only developer
  panel over a real test server.

### pg-redis

The crate always compiles, so `cargo test` is useful even without services.
Tests skip cleanly when the relevant environment variable is unset or empty;
when a variable is set, connection and assertion failures are failures.

```sh
KELDSTONE_TEST_POSTGRES_URL='postgres://keldstone:keldstone@127.0.0.1:5432/keldstone' \
KELDSTONE_REDIS_URL='redis://127.0.0.1:6379' \
  bash scripts/test-consumers.sh
```

- `KELDSTONE_TEST_POSTGRES_URL` selects the PostgreSQL database. The fixture
  creates the companion fixed-schema tables (`CREATE TABLE IF NOT EXISTS`) in
  that database, so use a disposable database.
- `KELDSTONE_REDIS_URL` selects Redis. Driver tests use unique key prefixes;
  the app-flow test uses the `pg-redis-consumer` namespace.

The PostgreSQL test covers the SQLx session store, auth/org stores, jobs,
webhooks, and audit. The Redis test covers sessions, rate limits, idempotency,
and Redis jobs. The app-flow test wires Redis sessions/rate limits/login
lockout with PostgreSQL auth/org stores and exercises login, `/auth/me`,
organization creation, logout, and session invalidation.

### fullstack-ts

The Rust API exports a manifest v2 contract. The script builds
`keldstone-client`, generates `client/api-client.ts` twice and compares the
output, typechecks `client/consumer.ts` against that client with strict
TypeScript, starts the fixture server binary, and runs
`client/runtime.test.mjs` against it.

The generated client is intentionally not checked in: the gate regenerates it
in the temporary copy and ignores the local development copy.

## Direct development

The checked-in path dependencies make the Rust fixtures runnable without the
gate:

```sh
cargo test --manifest-path fixtures/consumers/beacon-like/Cargo.toml
KELDSTONE_TEST_POSTGRES_URL=... KELDSTONE_REDIS_URL=... \
  cargo test --manifest-path fixtures/consumers/pg-redis/Cargo.toml
cargo run --manifest-path fixtures/consumers/fullstack-ts/Cargo.toml --bin export -- --manifest-v2
```

Direct runs exercise the workspace crates; they are not the packaging gate.

## CI

The suite fits the existing jobs that already install Rust, Node.js, pnpm, and
JavaScript dependencies. The required step for the current `client-e2e` job is:

```sh
bash scripts/test-consumers.sh
```

Live PostgreSQL and Redis assertions require a job with those services and the
two environment variables above. Use `--skip-ts` there if that job does not
install Node.js and pnpm.

The gate does not fetch Keldstone crates from crates.io and does not publish
anything.

## Current limitations

- Fixtures compile the feature combinations they use, not every feature of
  every packaged crate.
- PostgreSQL and Redis assertions are skipped when their URLs are absent, so a
  CI job without services does not cover those paths.
- The TypeScript consumer covers the manifest v2 workflow; the client
  package's own test suites cover manifest versions 1 through 6 and runtime
  edge cases.
- The script is a bash script and targets Unix-like development and CI hosts.
