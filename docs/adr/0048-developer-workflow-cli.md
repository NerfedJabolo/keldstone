# ADR 0048: Developer workflow CLI, starter panel, and drift checks

- Status: Accepted
- Scope: `keldstone` CLI and starter-template experience

## Decisions

1. The safe route catalog is exposed through starter exporters as
   `--catalog` and through `keldstone routes --catalog`. Catalog output adds route
   kind, request-streaming state, and contract-error reporting while the
   existing manifest/OpenAPI table remains compatible.
2. `keldstone new --with-panel` adds `keldstone-panel` to a starter and mounts it
   in `src/main.rs` only under `#[cfg(debug_assertions)]`. The mount is kept out
   of `src/lib.rs` so exporter and test binaries do not acquire panel routes;
   release builds do not expose the panel.
3. `keldstone dev` watches project inputs by default and rebuilds/restarts the
   application. `--no-watch` retains the one-shot `cargo run` behavior. The
   watcher uses polling (no new CLI dependency), resolves the selected binary
   from Cargo metadata, builds with Cargo JSON artifact messages, and runs the
   compiled executable directly so restart terminates only the application
   process and does not leave an orphaned server behind.
4. `keldstone client --check` regenerates into a temporary sibling file and
   compares it with the checked-in output without modifying the file. Missing,
   stale, or generator-failed results exit nonzero, making generated-client
   drift enforceable in CI.
5. Manifest version defaults remain unchanged (v2 for the CLI/default starter
   exporter); v5 remains explicit through `--manifest-v5` and is the format
   shown by the panel.
6. The CLI depends on `serde_json`, `keldstone-core` for the shared
   route-pattern parser, plus the standard library.
   Generated starter projects opt into `keldstone-panel` only when requested.

## Consequences

- New projects can discover the panel without manual dependency edits, while
  release builds and exporter catalogs stay free of panel routes.
- `keldstone dev` is a single-command development loop without requiring an
  external watcher; it polls the documented project inputs rather than
  watching arbitrary filesystem changes.
- `keldstone routes --catalog` and the panel share the same route inventory, and
  CI can reject stale generated clients.
