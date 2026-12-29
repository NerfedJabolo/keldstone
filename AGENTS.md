# Rustify agent guide

- Core crate: `crates/rustify`; keep its default dependency graph lean and make
  new capabilities opt-in companion crates.
- Companion integrations: jobs/mail/notify, auth session/SQLx/OAuth/passkey,
  pub/sub, storage, config, and the optional developer panel. They live under
  `crates/rustify-*` and each has its own feature-gated dependencies.
- Verify changes with focused commands first:
  `cargo test -p <crate> --features <needed>` and
  `cargo clippy -p <crate> --all-targets --features <needed> -- -D warnings`.
  CI runs the workspace matrices and starter smoke tests.
- Keep Node adapter parity work separate from these Rust-first capabilities.
  MCP/agent gateway work is intentionally not part of this roadmap.
- The developer panel (`rustify-panel`) is an embedded, loopback-only dev tool:
  mount it after application routes, never add a request proxy, and keep its
  frontend assets self-contained. Run `cargo test -p rustify-panel`,
  `cargo test -p rustify-panel --no-default-features`, and
  `node --test crates/rustify-panel/tests/js/*.test.mjs` when changing it.
- Never log secrets, tokens, message bodies, or provider credentials. Auth
  stores persist token hashes; `rustify-config::SecretString` redacts debug and
  display output.
- Run `scripts/check-workspace-footprint.sh` at each large wave boundary. Clean
  `target/` when it exceeds 6 GiB or free disk falls below 10 GiB.
- Documentation lives in `docs/`; update the roadmap, relevant ADR,
  integrations guide, cookbook/deployment notes, CI matrix, and release/package
  lists whenever a capability or feature changes.
