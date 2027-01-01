#!/usr/bin/env bash
# Pre-release verification for Keldstone. This script never publishes anything.
#
# Checks run in this order:
#   1. rustfmt, structural-control ratchets, and the verification matrix
#   2. workspace tests (all features)
#   3. clippy (all targets, all features, warnings denied)
#   4. MSRV check with Rust 1.95.0
#   5. cargo-deny
#   6. package manifests for every publishable crate
#   7. cargo-semver-checks against crates.io, when a published baseline exists
#
# Local prerequisites: rustup with the 1.95.0 toolchain, cargo-deny, and
# cargo-semver-checks (only needed once a crate has a published baseline).
# See docs/release.md for setup notes. Use --skip-deny or --skip-semver for an
# explicit local-only shortcut; the release workflow never passes those flags.

set -euo pipefail
set -E

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

skip_deny=0
skip_semver=0

usage() {
    cat <<'EOF'
Usage: scripts/release-check.sh [options]

Options:
  --skip-deny     Skip `cargo deny check` (local shortcut only)
  --skip-semver   Skip the crates.io SemVer baseline check (local shortcut only)
  -h, --help      Show this help

The script is read-only apart from build artifacts; it never publishes.
EOF
}

while (($# > 0)); do
    case "$1" in
        --skip-deny)
            skip_deny=1
            ;;
        --skip-semver)
            skip_semver=1
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "release-check: unknown argument: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

on_error() {
    local status=$?
    printf '\nrelease-check: FAILED (exit %s) at line %s: %s\n' \
        "$status" "${BASH_LINENO[0]}" "$BASH_COMMAND" >&2
    exit "$status"
}
trap on_error ERR

step() {
    printf '\n==> %s\n' "$1"
}

for tool in cargo python3; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "release-check: required tool not found: $tool" >&2
        exit 127
    fi
done

if ! command -v rustup >/dev/null 2>&1; then
    echo "release-check: rustup is required for the Rust 1.95.0 MSRV check" >&2
    exit 1
fi
if ! rustup toolchain list 2>/dev/null | grep -q '^1\.95\.0'; then
    echo "release-check: Rust 1.95.0 is not installed." >&2
    echo "  Install it with: rustup toolchain install 1.95.0 --profile minimal" >&2
    exit 1
fi

if [[ "$skip_deny" -eq 0 ]] && ! command -v cargo-deny >/dev/null 2>&1; then
    echo "release-check: cargo-deny is not installed." >&2
    echo "  Install it with: cargo install cargo-deny --locked" >&2
    exit 1
fi

tmpdir="$(mktemp -d)"
cleanup() {
    rm -rf -- "$tmpdir"
}
trap cleanup EXIT

step "Format"
cargo fmt --all --check

step "Structural controls"
python3 scripts/check-controls.py
python3 scripts/check-verification-matrix.py

step "Workspace tests (all features)"
cargo test --workspace --all-features --locked

step "Clippy (all targets, all features)"
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings

step "MSRV check (Rust 1.95.0)"
cargo +1.95.0 check --workspace --all-features --locked

if [[ "$skip_deny" -eq 1 ]]; then
    step "Supply-chain policy (cargo deny) - skipped"
    echo "Skipped because --skip-deny was passed."
else
    step "Supply-chain policy (cargo deny)"
    cargo deny check
fi

step "Package manifests for publishable crates"
order_file="$tmpdir/release-order.txt"
# This also verifies the snapshot in docs/release.md stays in sync.
python3 scripts/release_order.py --check-doc docs/release.md >"$order_file"
while IFS= read -r crate; do
    [[ -n "$crate" ]] || continue
    printf '  checking %s\n' "$crate"
    cargo package --list --locked --allow-dirty -p "$crate" >/dev/null
done <"$order_file"

step "SemVer checks against published crates.io baseline"
if [[ "$skip_semver" -eq 1 ]]; then
    echo "Skipped because --skip-semver was passed."
else
    baseline_file="$tmpdir/semver-baselines.txt"
    python3 scripts/semver_baseline.py >"$baseline_file"
    if [[ ! -s "$baseline_file" ]]; then
        echo "No publishable crate has a published stable crates.io baseline yet; skipping."
    else
        if ! command -v cargo-semver-checks >/dev/null 2>&1; then
            echo "release-check: cargo-semver-checks is required for a published baseline." >&2
            echo "  Install it with: cargo install cargo-semver-checks --locked" >&2
            echo "  The GitHub SemVer workflow installs it through the official action." >&2
            exit 1
        fi
        semver_command=(semver-checks check-release)
        while IFS= read -r crate; do
            [[ -n "$crate" ]] || continue
            semver_command+=(--package "$crate")
        done <"$baseline_file"
        cargo "${semver_command[@]}"
    fi
fi

printf '\nrelease-check: all requested checks passed. No packages were published.\n'
