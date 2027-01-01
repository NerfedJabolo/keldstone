# Stability and compatibility policy

This document defines the compatibility and support expectations for the
Keldstone Rust crates and their related release artifacts. It complements the
[compatibility and feature matrix](compatibility.md), the
[release checklist](release.md), the [security policy](../SECURITY.md), and the
[limitations](limitations.md). Where a behavior or platform is not listed as
guaranteed here, treat it as best-effort.

## Semantic Versioning

Keldstone follows [Semantic Versioning](https://semver.org/) for its published
Rust crates from `1.0.0` onward. The workspace is currently at `1.5.2`, a
backward-compatible patch on the `1.5.x` line. The published crates share the
workspace version, and internal path dependencies carry that same version so
the workspace can be published in dependency order.

- **Major releases** may make breaking changes to public API, feature flags,
  documented defaults, or supported toolchains.
- **Minor releases** add backward-compatible API and capabilities. They may add
  features, companion crates, optional dependencies, and platform coverage.
- **Patch releases** fix defects without breaking documented public API or
  feature-flag contracts.

Use matching Keldstone crate versions. Mixing versions across release lines, or
mixing a companion crate with a different `keldstone` major or minor, is not a
supported combination. The dependency and feature combinations that are
officially composed are listed in the [compatibility matrix](compatibility.md).

The SemVer gate compares each publishable crate with its latest stable crates.io
baseline using `cargo-semver-checks`. For the `1.5.2` patch the current
published baseline is `1.5.1`; the gate activates automatically for a crate
once it has a stable published baseline. The [release checklist](release.md)
describes the local checks and the CI workflow.

### What counts as public API

The compatibility surface is the public Rust API of each published crate plus
its documented Cargo feature flags and documented implications:

- public types, traits, functions, constants, macros, modules, and method
  signatures reachable from a published crate root;
- public enum variants and struct fields, subject to the enum rules below;
- Cargo feature names, their documented implications, and each published
  crate's documented default feature set;
- the contract-manifest versions accepted by the CLI and client generators, as
  documented in the [compatibility matrix](compatibility.md);
- documented security defaults and opt-in behavior when they are part of a
  feature's public contract.

Items marked `#[doc(hidden)]` are implementation details used by macros or
internal integrations. They are not intended for direct application use and
may change between releases. Types re-exported from third-party crates remain
governed by those crates' own versioning.

### Feature flags

Cargo features are public API. Adding a feature is a minor change. Removing or
renaming a feature, changing a feature's documented implications, or making a
previously working feature combination stop compiling is a breaking change.
Feature-flag removal or rename requires a major release, with the old name
kept as a documented forwarding alias for at least one minor release first.

Enabling a feature may add optional dependencies and compile additional code.
It does not install middleware, routes, stores, or exporters; those remain
explicit application configuration as described in the
[compatibility matrix](compatibility.md). The core `keldstone` crate's default
feature set is empty. A change to that default or to another crate's documented
default feature set is compatibility-sensitive and will be called out in the
release notes.

CI checks each `keldstone` and `keldstone-http` feature independently with
`cargo-hack`, in addition to explicit per-feature and combined-feature
matrices for the workspace. The compatibility matrix remains the reference for
which features and combinations are documented.

## Public enum evolution

Most public enums in the 1.x crates are exhaustive. Downstream code may match
them exhaustively, so adding a variant to an exhaustive public enum is a
breaking change and is not done in a 1.x minor or patch release.

New public enums that are expected to grow will be marked `#[non_exhaustive]`
from their first release. Adding variants to an enum that is already
`#[non_exhaustive]` is a minor change and is described in the release notes.
Marking an existing exhaustive enum as `#[non_exhaustive]` is itself a breaking
change for exhaustive matches and is reserved for a major release.

## Deprecation windows

We prefer additive changes and keep old APIs working while users migrate:

- **Public Rust items** are marked with `#[deprecated]`, with a replacement and
  migration guidance in the documentation and release notes. A deprecated item
  remains available for at least one minor release and is removed no earlier
  than the next major release.
- **Cargo features** that are being retired remain available as forwarding
  aliases for at least one minor release before removal in a major release.
  Cargo does not provide a portable deprecation warning for feature names, so
  the release notes and compatibility documentation are the warning.
- **Contract manifest versions** v1 through v6 remain accepted as documented in
  the [compatibility matrix](compatibility.md). Removing support for a manifest
  version is a major change. New manifest versions are additive and require
  explicit selection by the exporter or CLI.
- Route-level `Deprecation` and `Sunset` metadata is an application-facing
  feature for the routes an application serves; it is not a Keldstone API
  deprecation window.

## Minimum supported Rust version

The minimum supported Rust version (MSRV) for all published crates is **Rust
1.95**, using the 2024 edition. CI checks the full workspace with all features
on `1.95.0` and runs the normal test and lint matrices on the pinned current
toolchain.

Patch releases keep the declared MSRV. A minor release may raise it when a
required dependency or compiler feature makes that necessary; the new MSRV and
the reason will be stated in the release notes and the compatibility matrix. A
security fix may raise the MSRV in a patch release only when the alternative
would leave a supported version unfixed; that exception will be documented in
the advisory and release notes.

The MSRV is a lower bound, not an upper bound. Current stable Rust is expected
to work, and CI uses a pinned recent toolchain for reproducible checks.

## Platforms

The primary supported platform is Linux on x86_64 (`ubuntu-latest` in CI),
where the full workspace, all-feature, database, Redis, protocol-conformance,
and release matrices run.

To catch platform-specific regressions in the portable core, CI also compiles
and tests a focused subset on Windows and macOS:

- `keldstone-core`, `keldstone-http`, `keldstone-derive`, `keldstone`,
  `keldstone-clock`, `keldstone-flags`, and `keldstone-config`;
- default features, plus focused `keldstone-http` and `keldstone` test targets
  that do not depend on Unix-specific behavior.

This is compile and test evidence for the platform-neutral core, not a claim
that every companion crate, Cargo feature combination, database backend, or
deployment topology works on every host. In particular:

- `uds` and `systemd` are Unix-only features; systemd socket activation is not
  available on Windows.
- SQLx database, Redis, ACME, outbound HTTP, telemetry, and service-integration
  tests are exercised on Linux with the required services or fakes.
- Other targets, including musl, 32-bit targets, non-x86 architectures, WASM,
  and `no_std` builds, are not currently guaranteed or covered by CI.
- The Node adapter and npm packages have their own release cadence and platform
  support. CI runs the Node adapter on Node.js 22 and 24 on Linux; the optional
  native addon preview has a smaller supported set. See the
  [Node adapter guide](node-adapter.md) and [client guide](client.md).

## Security-fix support

Private vulnerability reporting and response expectations are in the
[security policy](../SECURITY.md). In summary:

- the latest minor line receives security fixes for all severities;
- the preceding minor line receives high-impact security fixes when a safe
  backport is practical;
- older lines are unsupported and do not receive guaranteed fixes;
- security fixes are normally delivered in patch releases, with a GitHub
  security advisory and upgraded dependency where appropriate.

Security fixes can require hardening a behavior that was previously possible,
for example by rejecting an unsafe configuration or changing a default. Such
changes are called out in the advisory and release notes even when they are
error-path hardening rather than a public API break. Dependency advisories that
are consciously accepted, and their rationale, are tracked in the
[security checklist](security.md#known-advisory-exceptions).

## What is not guaranteed

Semantic Versioning and this policy do not cover:

- private modules, internal representations, build scripts, and behavior not
  documented as a contract, even when it can be observed;
- exact human-readable error text, log lines, tracing span fields, metrics
  labels, or debug formatting unless a specific format is documented as a
  stable contract;
- exact dependency versions, optional dependencies selected by a feature, or
  the transitive dependency graph; the [supply-chain policy](../deny.toml)
  governs accepted licenses and advisories;
- performance numbers, allocation budgets, benchmark results, or dedicated-host
  performance claims;
- the exact output formatting or file layout of generated clients, rustdoc
  HTML, or documentation prose, beyond the documented generated API and
  manifest semantics;
- unpublished crates and packages: `keldstone-node`, `keldstone-node-native`,
  `keldstone-docs-examples`, and the benchmark crate are not published Rust
  SemVer surfaces; the npm packages have their own versions and release
  channels;
- unsupported release lines, forks, modified copies, and third-party services
  or dependencies;
- a particular response or fix deadline. The acknowledgement and disclosure
  targets in the security policy are best-effort expectations, not service
  levels, and the project does not offer long-term-support branches beyond the
  security-fix window above.

Legacy `rustify-*` 1.0.0 crates are yanked and unsupported. Use the Keldstone
namespace for new and supported deployments.

## Documentation and API linting

CI builds the workspace documentation and the all-features documentation with
`RUSTDOCFLAGS="-D warnings"`, so broken intra-doc links and other rustdoc
warnings fail the build.

The workspace does not currently enable `missing_docs` (or
`#![warn(missing_docs)]`) across every crate. Turning it on workspace-wide in a
hygiene-only change would require documenting the entire existing API and
would obscure functional changes. The scoped plan is to document public items
crate by crate, beginning with the core `keldstone`, `keldstone-core`,
`keldstone-http`, and `keldstone-derive` surfaces, and then enable the lint for
those crates once their public API is documented. New public items should be
documented as they are added so that this coverage does not regress.
