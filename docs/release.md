# Release checklist

This document tracks packaging, publishing, and release automation for the
Rust crates and the experimental Node adapter. The public project home is
<https://github.com/NerfedJabolo/keldstone>. The current release target is
Keldstone 1.5.2. Keldstone 1.5.1 is the published SemVer baseline; 1.5.2 is a
backward-compatible patch release.

The compatibility and support commitments for a release are defined in the
[stability policy](stability.md). Security reporting and supported-version
details are in the [security policy](../SECURITY.md).

## Metadata

- Crate naming: core package `keldstone` (library target `keldstone`),
  derive package `keldstone-derive`, CLI package
  `keldstone-cli` (binary `keldstone`); companion packages use the
  `keldstone-*` namespace. The project was previously staged as Rustify;
  the already-published `rustify-*` 1.0.0 crates are yanked/deprecated in
  favor of the unique Keldstone namespace.
  `.github/workflows/yank-legacy.yml` is the one-time, manually confirmed
  workflow that yanks those eight legacy crate versions.

- Workspace license: `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`).
- MSRV: Rust 1.95 (edition 2024 plus the strongest direct dependency MSRV;
  OpenDAL 0.60 requires 1.95).
- Database stack: SQLx 0.9.1 and SeaORM 2.0.4 (both require Rust 1.94, below
  the workspace MSRV). Bundled SQLite resolves through `libsqlite3-sys` 0.40.0
  (SQLite 3.54.1), which clears RUSTSEC-2026-0459; remaining accepted
  advisories are listed in the
  [security guide](security.md#known-advisory-exceptions). `keldstone-seaorm`
  now requires SeaORM 2.0; downstream SeaORM 1.x users must upgrade when
  adopting 1.0.0.
- Internal path dependencies carry the shared workspace version so Cargo can
  package workspace crates in dependency order.
- Publishable crates set `repository`, per-crate `documentation`
  (`docs.rs/<crate>`), shared keywords/categories, and crate-local READMEs.
- The root MIT/Apache license texts are copied into each crate directory, so
  published packages include both.

### Lockfile refresh for the release

Keldstone 1.0.0 upgrades SQLx to 0.9.1 and `keldstone-seaorm` to SeaORM 2.0.4. The
refreshed dependency resolution must be committed in `Cargo.lock` before
cutting the release; the SQLx work owns that lockfile update. Release checks
and publishing use `--locked`, so a stale lockfile fails before anything is
published. Downstream applications upgrading from SQLx 0.8 should refresh an
existing lockfile for SQLx 0.9 as described in the
[security guide](security.md#known-advisory-exceptions) (`cargo update -p
libsqlite3-sys`, keeping 0.39.0 or newer). Do not publish from a stale
lockfile.

## Release automation

The release workflow is intentionally split between checks and publication:

- `scripts/release_order.py` derives the Rust publish order from Cargo
  metadata.
- `scripts/release-check.sh` runs every pre-release gate. It never publishes.
- `scripts/semver_baseline.py` guards the SemVer job before a crates.io
  baseline exists.
- `scripts/release_artifacts.py` builds package tarballs, the SBOM, and
  checksums without publishing.
- `scripts/test-consumers.sh` packages every publishable crate, builds the
  consumer fixtures against the unpacked package artifacts, and typechecks and
  runs the generated TypeScript client. It is a separate release gate, not one
  of the steps inside `scripts/release-check.sh`.
- The release verification job also runs `scripts/test-starters.sh --release`
  and `scripts/test-consumers.sh` with disposable PostgreSQL and Redis service
  containers, so the packaged consumer and release-mode starter gates run
  before publishing.
- The release verification job attests the artifact bundle with
  `actions/attest@v4` before upload.
- `scripts/publish_crates.py` plans (default) or publishes (`--execute`) Rust
  crates in order.
- `.github/workflows/semver.yml` is the PR SemVer gate.
- `.github/workflows/release.yml` is the opt-in tag/manual release workflow.

### Release order

Run the generator from the repository root:

```sh
python3 scripts/release_order.py
```

It uses `cargo metadata --no-deps --locked` and prints publishable workspace
crates in topological dependency order, one package name per line. Dependencies
include normal, build, optional, and versioned dev dependencies (Cargo resolves
versioned workspace dev dependencies at publish time; path-only dev
dependencies are stripped from packaged manifests). Crates marked
`publish = false` are excluded, including `keldstone-node`,
`keldstone-node-native`, `keldstone-benchmarks`, and `keldstone-docs-examples`.
Ties are broken alphabetically so the output is deterministic. The generator
fails clearly on a dependency cycle or when a publishable crate depends on a
non-publishable workspace crate.

The current generated order is:

<!-- release-order:start -->
```text
keldstone-audit
keldstone-auth-password
keldstone-client-gen
keldstone-clock
keldstone-auth-totp
keldstone-config
keldstone-core
keldstone-cache
keldstone-cli
keldstone-derive
keldstone-flags
keldstone-http
keldstone-lease
keldstone-telemetry
keldstone-trace
keldstone
keldstone-acme
keldstone-auth-ui
keldstone-authz-casbin
keldstone-http-client
keldstone-auth-jwt
keldstone-i18n
keldstone-jobs
keldstone-lambda
keldstone-pubsub
keldstone-seaorm
keldstone-storage
keldstone-templates
keldstone-mail
keldstone-auth-session
keldstone-auth-api-key
keldstone-auth-oauth
keldstone-auth-passkey
keldstone-auth-sqlx
keldstone-redis
keldstone-tenancy
keldstone-orgs
keldstone-auth-saml
keldstone-auth-sso
keldstone-scim
keldstone-sqlx
keldstone-tower
keldstone-webhook
keldstone-notify
keldstone-webhooks
keldstone-panel
keldstone-stack
keldstone-testkit
```
<!-- release-order:end -->

`scripts/release-check.sh` and the release workflow verify this snapshot with
`python3 scripts/release_order.py --check-doc docs/release.md`. Regenerate the
block after adding, removing, or renaming a crate.

### Pre-release checks

Run all required checks with:

```sh
bash scripts/release-check.sh
```

The script runs these gates in order and stops at the first failure:

1. `cargo fmt --all --check`, `scripts/check-controls.py`, and
   `scripts/check-verification-matrix.py`
2. `cargo test --workspace --all-features --locked`
3. `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`
4. `cargo +1.95.0 check --workspace --all-features --locked`
5. `cargo deny check`
6. `cargo package --list --locked --allow-dirty -p <crate>` for every crate in
   the generated order, plus the docs-order check
7. `cargo semver-checks check-release --package <crate>` for every crate that
   has a published stable crates.io baseline (skipped with a notice when none
   exists yet)

The script never publishes. `--skip-deny` and `--skip-semver` exist for
explicit local shortcuts; the release workflow does not use them. The
`--allow-dirty` flag on package listing allows local inspection; it is not
used by the release workflow.

Install the local prerequisites once:

```sh
rustup toolchain install 1.95.0 --profile minimal
cargo install cargo-deny --locked
cargo install cargo-semver-checks --locked
```

`cargo-semver-checks` is only required once at least one crate has a published
baseline. The release workflow installs `cargo-deny` and
`cargo-semver-checks` from source before running the checks. The release
scripts use Python 3.11 or newer (the SBOM reader uses `tomllib`).

### Consumer acceptance

The packaged consumer gate runs separately from `scripts/release-check.sh`:

```sh
bash scripts/test-consumers.sh
```

It packages each publishable crate with `cargo package --no-verify`, validates
the normalized internal dependency versions, and builds real multi-crate
consumer applications from the unpacked `.crate` artifacts. The fullstack
fixture also generates, typechecks, and executes its TypeScript client using
`packages/client`. See
[fixtures/consumers/README.md](../fixtures/consumers/README.md) for the fixture
coverage and direct-development commands.

Live PostgreSQL and Redis assertions in the service fixture are controlled by
`KELDSTONE_TEST_POSTGRES_URL` and `KELDSTONE_REDIS_URL`; they skip cleanly when
either URL is unset. The suite needs Node.js 22 or newer and pnpm dependencies
installed for the TypeScript fixture; `--skip-ts` omits that part. The release
workflow and the CI client-e2e job run the suite with those service variables
set. For a local or other CI job that already installs Rust, Node.js, pnpm, and
the JavaScript dependencies, add:

```sh
bash scripts/test-consumers.sh
```

For live service coverage, add the two environment variables in a job with
PostgreSQL and Redis services (or use `--skip-ts` in a Rust-only job).

### SemVer gate

`.github/workflows/semver.yml` runs on pull requests and on pushes to `main`
and `master`. It first runs `python3 scripts/semver_baseline.py
--github-output` to determine which publishable crates have a stable,
non-yanked crates.io release. It passes that list to the current documented
usage of:

```yaml
- uses: obi1kenobi/cargo-semver-checks-action@v2
```

The action compares each selected crate with its latest published crates.io
baseline. Keldstone 1.5.1 is the baseline for the 1.5.2 release. New companion
crates without a baseline are skipped individually; a SemVer failure for a
published crate fails the job.

The action installs the latest `cargo-semver-checks` and stable Rust by
default. Pin the tool with the action's `version` input and the toolchain with
`rust-toolchain` if a release needs reproducibility beyond the action's
documented defaults. For local checks use `cargo semver-checks check-release
--package <crate>` after the `cargo install cargo-semver-checks --locked`
setup above; the workflow intentionally passes only crates that have a
baseline so the pre-publication state is handled explicitly rather than by the
action's error path.

### SBOM, package artifacts, and checksums

Build the release bundle from a clean tag checkout:

```sh
pnpm install --frozen-lockfile
python3 scripts/release_artifacts.py --output-dir target/release-artifacts --tag v1.5.2
pnpm --filter keldstone-client pack --dry-run
```

The optional final command is a quick npm manifest check. The artifact script:

- writes `release-order.txt` with the generated Rust publish order;
- builds one `.crate` per publishable crate with `cargo package --locked
  --no-verify` **after those versions are available on crates.io** (the actual
  `cargo publish` still performs Cargo's normal verification). Pass
  `--skip-cargo` for the pre-publication bundle used by the release workflow;
  run without it after publication to archive the `.crate` snapshots;
- builds the `keldstone-client` and `keldstone-node` npm tarballs with
  `pnpm pack`; `keldstone-node-native` is included only when
  `--include-native` is passed, and it is never published by default;
- writes `keldstone-sbom.json`, a CycloneDX 1.5 document assembled from
  `cargo metadata` and `Cargo.lock`: every resolved package's name, version,
  license expression, crates.io/local source, SHA-256 lockfile checksum, and
  the dependency graph, with release tag/commit and GitHub run metadata as
  properties. No extra SBOM tool install is required (avoiding a
  `cargo-cyclonedx` installation for this simple inventory);
- writes `SHA256SUMS` covering every other file in the bundle.

It refuses to write into a non-empty output directory so stale files cannot
be hashed accidentally. Verify the checksums with:

```sh
(cd target/release-artifacts && sha256sum -c SHA256SUMS)
```

The pre-publication release workflow uploads the `target/release-artifacts`
directory (npm tarballs, SBOM, release order, and checksums) as the
`release-artifacts` workflow artifact. It is produced by the verification job
and is not a publication step.

## Release workflow and required setup

`.github/workflows/release.yml` is deliberately opt-in:

- a push of a tag matching `v*` runs verification and, after the protected
  environment is approved, publishes the Rust crates;
- `workflow_dispatch` requires an explicit `tag` input and an explicit
  `confirm_publish` input (default `false`) before the publish jobs can run. A
  dispatch with confirmation false verifies and builds artifacts only;
- npm publication is never automatic on a tag push. It requires a manual
  dispatch with `publish_npm` set to true. `publish_client` controls whether
  `keldstone-client` is published (default true); `keldstone-node` is
  published unless `publish_node` is set to false, and `keldstone-node-native`
  requires the additional `publish_node_native` opt-in together with
  `publish_node`.

The verification job checks out the tag, validates it and all publishable
crate versions with `scripts/verify_release_tag.py`, runs
`scripts/release-check.sh`, sets up Node/pnpm, packs the npm tarballs, builds
the SBOM and checksums, attests the artifact bundle, and uploads
`release-artifacts`. The Rust publication is split into three sequential
matrix batches of at most 20 new crates each; each batch checks out the exact
verified commit, verifies the artifact checksums, requires the registry token,
and publishes in generated dependency order with
`scripts/publish_crates.py --execute --max-new-crates 20 --new-crate-interval
600`. The npm publication is a separate job that runs after the Rust batches
only when explicitly requested. The Rust publisher:

- skips a crate version that is already in the crates.io index, making reruns
  resumable;
- waits for each uploaded version to appear in the sparse index before
  publishing its dependants;
- paces brand-new crate names by 10 minutes (crates.io permits an initial
  burst of five and then one new crate per 10 minutes), and parses a `429 Too
  Many Requests` retry timestamp if the limit is still hit;
- supports `--max-new-crates` so each batch stays below GitHub's six-hour job
  limit; the batches are ordered and cover up to 60 new crate names;
- retries a failed upload up to three times (with a delay) in case the failure
  was index propagation, but never retries a version already visible;
- refuses to run without the explicit `--execute` flag (the default is a
  read-only plan).

A workspace-wide `cargo publish --dry-run` is not a useful preflight for an
initial release: Cargo resolves versioned workspace dependencies against
crates.io, so a dependant cannot be verified until its dependencies are
already published. After a dependency is live, use
`cargo publish --dry-run --locked -p <crate>` for an individual preflight.
The ordered publisher above handles that sequencing by publishing and waiting
for each crate before moving to its dependants.

### Release artifact attestations

The verification job produces a GitHub artifact attestation for the release
bundle with `actions/attest@v4`. The job is granted the narrowly scoped
`id-token: write`, `attestations: write`, and `artifact-metadata: write`
permissions needed for signing and storing the attestation; the workflow's
other jobs keep `contents: read`. The attestation binds every file in
`target/release-artifacts` (the npm tarballs, `keldstone-sbom.json`,
`release-order.txt`, and `SHA256SUMS`) to the verification workflow run using a
Sigstore-backed SLSA build-provenance predicate.

Attestation verification requires a public repository (the project home is
public) or GitHub Enterprise Cloud for private repositories. After downloading
the `release-artifacts` workflow artifact, verify a subject with the GitHub
CLI:

```sh
gh attestation verify target/release-artifacts/SHA256SUMS \
  --repo NerfedJabolo/keldstone
```

The attestation covers the pre-publication bundle. It does not replace the
checksums and SBOM, and it does not cover the `.crate` snapshots generated
after publication with the archive mode of `scripts/release_artifacts.py`.
The npm publication job still uses `NPM_TOKEN`; npm registry provenance is not
enabled by this step.

### Required GitHub configuration

Create a protected GitHub environment named `release` (Settings →
Environments) and configure:

- required reviewers (and, ideally, prevent self-review) so publish jobs
  cannot run without approval;
- deployment branch/tag rules as appropriate. To support both tag pushes and
  manual dispatch from the default branch, allow the default branch and `v*`
  tags; if you restrict to tags only, dispatch from the tag itself. The
  workflow still requires the dispatch tag to be an actual git tag and match
  every publishable crate version;
- secrets scoped to the `release` environment:

| Secret | Used for |
| --- | --- |
| `CARGO_REGISTRY_TOKEN` | `cargo publish` for the Rust crates; a crates.io API token with publish permission (including `publish-new` for first-time crates) for the `keldstone-*` packages |
| `NPM_TOKEN` | npm publication of `keldstone-client`, `keldstone-node`, and optionally `keldstone-node-native`; use an automation or granular token allowed to publish those packages without interactive 2FA |
| `GITHUB_TOKEN` | automatic; checkout and workflow steps that need the token. The verify job grants `contents: read`, `id-token: write`, `attestations: write`, and `artifact-metadata: write` for artifact attestation; every other job grants only `contents: read`. |

The workflow can also use repository secrets for the same names, but environment
secrets are preferred so approval and secret access are coupled. It fails with
an explicit message if `CARGO_REGISTRY_TOKEN` (or `NPM_TOKEN` when npm
publication is requested) is missing. Protect `v*` tags with a repository
ruleset so only authorized releases can create the tag that triggers a tag
publish.

### Release procedure for 1.5.2

1. Confirm the sibling sweep is complete: every fixed bug class was searched
   across all crates, every affected sibling is fixed, and any new or changed
   guarantee has a named test in
   [verification-matrix.md](verification-matrix.md). Ensure `Cargo.lock` is
   refreshed for the release and committed.
2. Set the shared workspace and publishable crate versions to the release
   version with `python3 scripts/bump_version.py <version>`, which updates
   manifests, internal dependency versions, CLI/template/fixture assets,
   current documentation snippets, and `Cargo.lock`. It intentionally leaves
   narrative release documents for manual review. Keep the Node packages on
   their own versioning rules below.
3. Run `bash scripts/release-check.sh`, `bash scripts/test-starters.sh
   --release`, and `bash scripts/test-consumers.sh` on the final tree (the
   consumer suite uses PostgreSQL/Redis service URLs when provided). The release
   workflow also runs these gates before publication. The release-mode starter
   matrix builds every template and boots each generated server against its
   documented smoke route.
4. Tag the release (for this cycle, `v1.5.2`) and push the tag. Approve the
   `release` environment when the Rust publish batches request it. Normal
   releases update existing crate names; initial releases with many new crate
   names are paced at crates.io's new-crate limit. This minor has no new crate
   names.
5. Inspect the `release-artifacts` workflow artifact: `SHA256SUMS`,
   `keldstone-sbom.json`, `release-order.txt`, and the npm tarballs. The
   checksums must validate before treating the release as complete. Verify the
   bundle attestation with the `gh attestation verify` command shown above.
   After publication, run `python3 scripts/release_artifacts.py --skip-npm` on
   the clean tag checkout to archive the `.crate` snapshots.
6. For npm, dispatch the Release workflow on the tag with `confirm_publish` and
   `publish_npm` enabled. `publish_client` defaults to true and publishes
   `keldstone-client`; set it to false for a Node-only release. `keldstone-node`
   is published with dist-tag `experimental` unless `publish_node=false` is
   selected. For 1.5.2 no npm dispatch is required: the Node packages do not
   change and remain at `1.1.0` and `0.3.0-experimental.0`. Enable
   `publish_node_native` only when the preview package is intentionally being
   published.
7. Verify `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features
   --no-deps` and the published API reference, then create/update the GitHub
   release notes from the tag and artifact evidence as needed.

### Release batching and candidates

Unless a bug is an active security vulnerability or blocks compilation or
boot, batch non-urgent patch fixes and publish one assessed patch rather than
cutting 48-crate releases for one or two nits. Before promoting a minor
release or any release with a security, parser, protocol, or public-API change,
run the full offline adversarial rehearsal: `scripts/release-check.sh`,
`scripts/test-starters.sh --release`, and `scripts/test-consumers.sh` against
the final commit, and exercise the documented egress, authority, header, and
resource-limit claims. A release candidate tag or a local-registry rehearsal
is preferred when those gates cannot be completed before publication.

Dedicated-host performance certification is not available for this release.
The benchmark harness and release-report procedure are included, but no
throughput/p99 parity claim is published; the pre-registered protocols remain
the basis for a later certification pass.

## Node adapter experimental release

The Node adapter is versioned for an explicit experimental channel, not as 1.0:

- package: `keldstone-node` `0.3.0-experimental.0` (npm dist-tag `experimental`);
- client package: `keldstone-client` `1.1.0` (published separately, then
  `keldstone-node` with `npm publish --tag experimental`);
- optional native transport: `keldstone-node-native` remains `0.5.0-preview.0`
  and is opt-in; publish it only through the workflow's explicit
  `publish_node_native` input (or manually) and never as part of a normal tag
  push;
- certification status: Node-native application/contract parity is
  implemented, while dedicated-host performance certification is intentionally
  deferred and no performance claim is made;
- verify before packing:

```sh
pnpm install --frozen-lockfile
pnpm --filter keldstone-node test
pnpm --filter keldstone-node-native test
node scripts/check-node-parity.mjs
pnpm --filter keldstone-node pack --dry-run
```

The release workflow's npm path runs the client and node tests and the Node
parity audit before publication; the native test runs only when the native
preview is explicitly selected. Both npm packages carry the MIT/Apache license
texts and repository metadata.
