# __PACKAGE__

Generated with `keldstone new --template stack`.

This starter uses the optional `keldstone-stack` layer:

- `AppContext<()>` with typed services for SQLx, jobs, mail, and storage;
- an in-memory SQLite database by default (`DATABASE_URL` overrides it);
- a debug-mounted developer panel at `/_keldstone/`;
- the exporter binary for routes, OpenAPI, and manifest v2/v3/v4/v5/v6.

__BATTERY_NOTE__

```sh
keldstone dev
keldstone routes --catalog
keldstone openapi
keldstone client client.ts
```
