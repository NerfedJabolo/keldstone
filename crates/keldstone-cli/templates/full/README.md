# __PACKAGE__

Generated with `keldstone new --template full`.

The starter includes:

- an SQLx SQLite pool with a migration and seed row;
- an Askama-rendered index page;
- a typed `/api/users` JSON route;
- the CLI export binary for routes, OpenAPI, and client generation.
- SQLite-backed background workers and a job-admin binary
  (`keldstone jobs list`, `get`, `retry`, `cancel`, `purge`).
- Session-backed JSON auth routes (`/auth/register`, `/auth/login`,
  `/auth/me`, `/auth/logout`, password reset/verification/magic-link routes)
  backed by the fixed SQLx auth store. Add a mailer for email delivery.
- Session storage in this starter is in-memory; configure a shared session
  store for multi-instance production deployments.
- `config/default.toml`, a project `doctor` binary, and root `AGENTS.md` for
  local checks and agent-guided development.

```sh
keldstone dev
keldstone routes
keldstone routes --catalog
keldstone openapi
keldstone client client.ts
keldstone dev --bin worker
keldstone jobs -- list
keldstone db migrate
keldstone db status
keldstone doctor
```

Set `DATABASE_URL` to use a persistent SQLite URL; the default is an in-memory
database. `KELDSTONE_ADDR` selects the listen address (default
`127.0.0.1:3000`).
__PANEL_NOTE__
__BATTERY_NOTE__
