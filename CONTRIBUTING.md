# Contributing to Keldstone

Thanks for helping improve Keldstone. This repository contains a Rust workspace of framework and companion crates, the `keldstone` CLI, optional TypeScript/Node.js packages, and the release tooling. Contributions of bug reports, documentation fixes, tests, examples, and focused features are welcome.

By participating, you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md). For security vulnerabilities, use [private vulnerability reporting](SECURITY.md); do not open a public issue. Repository-specific engineering rules are in [AGENTS.md](AGENTS.md).

## Before you start

- Search existing issues and pull requests before opening a new one.
- For a substantial feature, new public API, new crate, or cross-crate change, open an issue or feature request first so the scope and design can be agreed before implementation.
- Keep pull requests focused. Unrelated refactors, formatting churn, and dependency upgrades make review harder.
- Version numbers, tags, release environments, crates.io publication, and npm publication are maintainer-controlled. Do not change versions, create tags, or publish as part of a regular pull request.

## Development setup

The workspace uses Rust edition 2024 and an MSRV of Rust 1.95. `rust-toolchain.toml` selects a local `stable` toolchain with `rustfmt` and `clippy`. CI also checks the declared MSRV.

```sh
rustup toolchain install 1.95.0 --profile minimal
rustup toolchain install stable --profile minimal --component rustfmt --component clippy
rustup show
```

The TypeScript client, panel frontend, and Node adapter use Node.js 22 or 24 and pnpm 11.28.5 (the version in `package.json`). CI uses Node.js 24 for the client/panel jobs and Node.js 22 and 24 for the adapter.

```sh
corepack enable
corepack prepare pnpm@11.28.5 --activate
pnpm install --frozen-lockfile
```

For the full release gates, install the optional tools described in the [release checklist](docs/release.md): `cargo-deny`, `cargo-semver-checks`, and Python 3.11 or newer. Live Redis, PostgreSQL, and MySQL tests require those services; most code changes do not.

## Focused verification

Run the checks that cover your change, not only the whole-workspace commands. The existing CI matrices in [.github/workflows/ci.yml](.github/workflows/ci.yml) are the reference for the expected feature combinations.

```sh
cargo fmt --all --check

# Replace the crate and features with the ones you changed.
cargo test -p keldstone --features validation,testing
cargo clippy -p keldstone --all-targets --features validation,testing -- -D warnings
```

Useful focused commands:

```sh
# Core HTTP and typed-contract changes
cargo test -p keldstone-core
cargo test -p keldstone-http --features testing
cargo test -p keldstone-derive

# JavaScript-facing changes
pnpm --filter keldstone-client test
pnpm test:panel
pnpm --filter keldstone-node test
node scripts/check-node-parity.mjs

# CLI, starters, and documentation examples
cargo test -p keldstone-cli
cargo test -p keldstone-docs-examples
bash scripts/test-starters.sh

# Packaged consumer fixtures (install pnpm dependencies for the TypeScript app)
bash scripts/test-consumers.sh
```

Documentation builds are warning-clean in CI for the workspace and for all features:

```sh
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
```

When a change touches a feature flag, check the affected features and documented combinations. When a change is platform-neutral, keep Unix-only code and tests appropriately gated; CI runs the platform-neutral core crates on Windows and macOS.

The core pre-release command is:

```sh
bash scripts/release-check.sh
```

It runs formatting, all-feature tests, all-target/all-feature clippy, the MSRV check, supply-chain policy, package manifests, the release-order snapshot, and SemVer checks when a crates.io baseline exists. Maintainers run it before a release; use `--skip-deny` or `--skip-semver` only as an explicit local shortcut and say so in the pull request.

The release workflow additionally runs the release-mode starter matrix and the
packaged consumer acceptance gate before publishing:

```sh
bash scripts/test-starters.sh --release
bash scripts/test-consumers.sh
```

Together with `release-check.sh`, these are the complete pre-release gates. The
consumer gate needs Node.js 22+, pnpm-installed dependencies for the
TypeScript fixture, and optionally `KELDSTONE_TEST_POSTGRES_URL` and
`KELDSTONE_REDIS_URL` for its live service assertions.

If you could not run a check, say which one and why. Do not claim verification that you did not perform.

## Feature and documentation expectations

- Keep the core `keldstone` default feature set empty and its default dependency graph lean. New capabilities should usually be opt-in Cargo features or companion crates, with their own feature-gated dependencies.
- Feature flags are public API. Do not rename or remove a feature in a minor release, and treat changes to documented feature implications as compatibility changes. Document new features in the [compatibility matrix](docs/compatibility.md) and add them to the relevant CI feature matrix.
- Every new feature must compile on its own. CI runs `cargo hack check -p keldstone-http --each-feature --locked` and `cargo hack check -p keldstone --each-feature --locked`; install `cargo-hack` to reproduce those checks locally.
- A compiled feature is not an installed middleware, route, store, or exporter. New controls must remain explicit and opt-in unless the change is deliberately a documented default.
- Update the documentation that describes the changed behavior. Depending on the change, this includes the [framework guide](docs/framework.md), [integrations guide](docs/integrations.md), [cookbook](docs/cookbook.md), [deployment guide](docs/deployment.md), [security checklist](docs/security.md), [provider recipes](docs/providers.md), and the relevant roadmap or ADR.
- Record user-visible changes in [CHANGELOG.md](CHANGELOG.md) with the existing section structure. Do not invent a new release heading for an unreleased change unless a maintainer asks for it.
- New publishable crates need a crate README, both license files, workspace metadata, a workspace-table entry in [README.md](README.md), the release order generated by `python3 scripts/release_order.py`, and an entry in the release documentation. Add them to `[workspace] members` and the CI package-manifest list.
- Add regression tests for bug fixes and focused tests for new behavior. Use the `keldstone-docs-examples` crate for documentation code that should remain compile-tested.
- Do not add `unsafe` code. The workspace denies it; test-only allocator harnesses are the narrow documented exception.
- Do not log secrets, tokens, message bodies, provider credentials, or personal data. Use `keldstone-config::SecretString` or an equivalent redacted type for sensitive values, and use synthetic data in tests and reports.

## Sibling sweep and regression guards

Before closing a bug fix, answer one question in the pull request: **where
else in the workspace does this exact pattern exist?** Search beyond the crate
that reported the bug, fix every affected sibling in the same pull request,
and add the guard that prevents another copy.

- Use the shared building blocks instead of local variants:
  `keldstone_core::truncate_utf8` for bounded diagnostics,
  `keldstone::host` for Host/authority/origin decisions,
  `keldstone_core::KeyBuilder` for multi-part keys, `Response`'s shared
  sensitive-header helpers, and the shared outbound HTTP policy.
- Mechanically enforced ratchets live in `clippy.toml` and
  `scripts/check-controls.py`. Do not add a crate-level allow to bypass a ban;
  use a targeted allow with a comment at a reviewed low-level construction
  point, or migrate the call to the shared helper.
- Add or update focused regression tests, and add the relevant claim/test row
  to [docs/verification-matrix.md](docs/verification-matrix.md). CI checks that
  every named test in the matrix still exists.
- For parser, protocol, backend, generator, and security-gate fixes, include
  the cross-protocol or cross-backend case that would have caught the sibling
  divergence, not only the originally reported path.

## Commit and pull-request style

- Branch from the default branch and keep one logical change per commit or pull request.
- Use the established commit prefixes where they fit: `fix:`, `feat:`, `docs:`, `ci:`, `test:`, and `release:`. Write an imperative subject, keep it reasonably short, and explain the reason and tradeoffs in the body.
- Reference the relevant issue in the pull request. A fix should say what problem it resolves and how it was verified.
- Fill out the pull-request template, including the verification and security notes. Mark work in progress as a draft until it is ready for review.
- Keep CI green. Reviewers may ask for a smaller change, additional tests, or updated documentation.
- Do not force-push over review history unless a maintainer asks; prefer follow-up commits during review.

## Secrets and security

- Never commit tokens, private keys, credentials, `.env` files, production configuration, or customer data. Use placeholder values and synthetic fixtures.
- Redact secrets and personal data from logs in issues, pull requests, and reports.
- If you discover a vulnerability, follow [SECURITY.md](SECURITY.md). Do not open a public pull request that demonstrates an exploit against a supported release.

## Licensing

Keldstone is dual-licensed under MIT OR Apache-2.0. Unless you explicitly state otherwise, contributions intentionally submitted for inclusion are licensed under those same terms, as described in [README.md](README.md#license). No separate contributor license agreement or sign-off requirement applies today.

If you contribute code you did not write, make sure its license is compatible with MIT OR Apache-2.0 and preserve the required attribution. If your employer owns your work, confirm that you have permission to contribute it under these terms.

## Code of conduct reports

Conduct concerns are handled as described in [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). Please report them privately; do not open a public issue with incident details.
