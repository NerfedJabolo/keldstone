# __PACKAGE__

Generated with `rustify new --template stack`.

This starter uses the optional `rustify-stack` layer:

- `AppContext<()>` with typed services for SQLx, jobs, mail, and storage;
- an in-memory SQLite database by default (`DATABASE_URL` overrides it);
- a debug-mounted developer panel at `/_rustify/`;
- the exporter binary for routes, OpenAPI, and manifest v2/v3/v4/v5/v6.

__BATTERY_NOTE__

```sh
rustify dev
rustify routes --catalog
rustify openapi
rustify client client.ts
```
