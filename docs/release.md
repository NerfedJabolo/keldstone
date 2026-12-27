# Release checklist

This document tracks the packaging and publishing checks for the Rust crates.
The workspace currently has no public repository or homepage URL, so those
Cargo fields are intentionally left unset until one is chosen.

## Metadata

- Workspace license: `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`).
- MSRV: Rust 1.89 (edition 2024 plus the strongest direct dependency MSRV).
- Internal path dependencies carry the version `1.0.0` so Cargo can package
  workspace crates in dependency order.
- The root MIT/Apache license texts are copied into each crate directory and
  the root README is inherited through `readme.workspace = true`, so published
  packages include both.

## Checks

Run these from the repository root:

```sh
cargo fmt --all --check
cargo test --workspace --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo package --list --allow-dirty -p rustify-core
cargo package --list --allow-dirty -p rustify-http
cargo package --list --allow-dirty -p rustify-derive
cargo package --list --allow-dirty -p rustify
cargo package --list --allow-dirty -p rustify-cli
```

For the companion crates, package and publish in dependency order:

```sh
cargo package --list --allow-dirty -p rustify-auth-password
cargo package --list --allow-dirty -p rustify-authz-casbin
cargo package --list --allow-dirty -p rustify-auth-jwt
cargo package --list --allow-dirty -p rustify-redis
cargo package --list --allow-dirty -p rustify-sqlx
cargo package --list --allow-dirty -p rustify-templates
cargo package --list --allow-dirty -p rustify-acme
cargo package --list --allow-dirty -p rustify-jobs
cargo package --list --allow-dirty -p rustify-mail
cargo package --list --allow-dirty -p rustify-notify
cargo package --list --allow-dirty -p rustify-auth-session
cargo package --list --allow-dirty -p rustify-auth-sqlx
cargo package --list --allow-dirty -p rustify-auth-oauth
cargo package --list --allow-dirty -p rustify-auth-passkey
cargo package --list --allow-dirty -p rustify-pubsub
cargo package --list --allow-dirty -p rustify-storage
cargo package --list --allow-dirty -p rustify-config
```

`rustify-node` and `rustify-benchmarks` are marked `publish = false`. The
TypeScript packages under `packages/` are published separately through npm and
are outside the Rust release command.

## Before publishing

1. Choose the public repository URL and add `repository`/`homepage` metadata to
   `Cargo.toml` and the showcase/docs links.
2. Run `cargo publish --dry-run -p rustify-core` and then the dependent crates
   in dependency order on a clean working tree.
3. Tag the release and publish the npm packages after the Rust crates.
4. Verify `cargo doc --workspace --all-features --no-deps` and the showcase site.
