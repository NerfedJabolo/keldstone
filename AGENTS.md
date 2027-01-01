# Keldstone agent guide

- Core crate: `crates/keldstone`; keep its default dependency graph lean and make
  new capabilities opt-in companion crates.
- Companion integrations: jobs/mail/notify, auth session/SQLx/OAuth/passkey,
  pub/sub, storage, config, and the optional developer panel. They live under
  `crates/keldstone-*` and each has its own feature-gated dependencies.
- Verify changes with focused commands first:
  `cargo test -p <crate> --features <needed>` and
  `cargo clippy -p <crate> --all-targets --features <needed> -- -D warnings`.
  CI runs the workspace matrices and starter smoke tests.
- Use the shared invariants rather than local reimplementations:
  `keldstone_core::truncate_utf8`, `keldstone::host`, `keldstone_core::KeyBuilder`,
  shared `Response` header helpers, and the `keldstone-http-client` egress/URL
  policy. Root `clippy.toml` bans direct string truncation and reqwest client
  construction; `scripts/check-controls.py` ratchets Host reads and raw time.
  Add any new documented guarantee to `docs/verification-matrix.md`.
- Keep Node adapter parity work separate from these Rust-first capabilities.
  MCP/agent gateway work is intentionally not part of this roadmap.
- The developer panel (`keldstone-panel`) is an embedded, loopback-only dev tool:
  mount it after application routes, never add a request proxy, and keep its
  frontend assets self-contained. Run `cargo test -p keldstone-panel`,
  `cargo test -p keldstone-panel --no-default-features`, and
  `node --test crates/keldstone-panel/tests/js/*.test.mjs` when changing it.
- Never log secrets, tokens, message bodies, or provider credentials. Auth
  stores persist token hashes; `keldstone-config::SecretString` redacts debug and
  display output.
- Run `scripts/check-workspace-footprint.sh` at each large wave boundary. Clean
  `target/` when it exceeds 6 GiB or free disk falls below 10 GiB.
- Documentation lives in `docs/`; update the roadmap, relevant ADR,
  integrations guide, cookbook/deployment notes, CI matrix, and release/package
  lists whenever a capability or feature changes.
- Developer learning material lives in `docs/tutorials/`; the runnable
  reference project is `tutorials/bookmarks`. Keep it a workspace member and
  run `cargo test -p bookmarks` and `cargo clippy -p bookmarks --all-targets --
  -D warnings` when its API changes.
