# ADR 0028: SQLx-backed session store

- Status: Accepted
- Date: 2026-12-26
- Scope: Shared session storage for SQLx applications
- Related: [ADR 0027](0027-request-limit-middleware.md)

## Context

Keldstone sessions shipped with an in-process memory store and an optional Redis
store. Applications using SQLx had to implement `SessionStore` themselves and
make schema and transaction decisions repeatedly. SQLx is intentionally kept
out of the core crate, so this belongs in `keldstone-sqlx` behind an opt-in
feature.

## Decisions

- Add the `sessions` feature in `keldstone-sqlx`, implying `keldstone/sessions` and
  adding `serde_json` for JSON body serialization.
- Use the fixed table `keldstone_sessions` with columns `id VARCHAR(255)
  PRIMARY KEY`, `data TEXT NOT NULL`, and `expires_at BIGINT NOT NULL`;
  export `SESSIONS_TABLE` and `CREATE_SESSIONS_TABLE_SQL`.
- Store timestamps as Unix epoch milliseconds. `load` returns `None` for
  expired rows; `save` naturally replaces expired or existing rows.
- Save with an explicit transaction that deletes the old row then inserts the
  new row, rather than dialect-specific upsert syntax. Select/insert/delete SQL
  chooses PostgreSQL placeholders or `?` for SQLite/MySQL from the SQLx driver
  name.
- Wrap an application-owned `Database<DB>`; expose `new`, `from_pool`,
  `database`, and `pool`. All SQLx driver features and migrations remain
  application-owned.
- Map SQLx and JSON errors to `SessionStoreError`; the sessions middleware maps
  store failures to its existing safe 500 response, so SQL details are not
  exposed to clients.

## Consequences

- SQLx applications can share sessions across processes with one store
  implementation.
- Save semantics are transactional and dialect-portable, at the cost of two
  statements per save.
- The fixed table is a deliberate contract; applications must run the provided
  DDL (or an equivalent migration) before serving sessions.
