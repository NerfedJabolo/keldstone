# __PACKAGE__

Generated with `rustify new --template full`.

The starter includes:

- an SQLx SQLite pool with a migration and seed row;
- an Askama-rendered index page;
- a typed `/api/users` JSON route;
- the CLI export binary for routes, OpenAPI, and client generation.

```sh
rustify dev
rustify routes
rustify openapi
rustify client client.ts
```

Set `DATABASE_URL` to use a persistent SQLite URL; the default is an in-memory
database. `RUSTIFY_ADDR` selects the listen address (default
`127.0.0.1:3000`).
