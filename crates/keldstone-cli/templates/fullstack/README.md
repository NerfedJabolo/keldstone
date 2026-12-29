# __PACKAGE__

Generated with `keldstone new --template fullstack`.

- `frontend/` is a Vite + TypeScript app; `vite build` writes to `public/`.
- The Rust server serves `public/` and exposes typed API routes and the
  exporter binary.
- `pnpm --dir frontend dev` proxies `/api` and `/_keldstone` to the Rust server.

__BATTERY_NOTE__

```sh
pnpm --dir frontend install
pnpm --dir frontend build
keldstone dev
```
