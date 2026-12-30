#!/usr/bin/env bash
# Consumer acceptance gate for Keldstone.
#
# This script verifies the packaged crate surface with real consumer
# applications. It:
#   1. packages every publishable workspace crate with `cargo package --no-verify`;
#   2. unpacks the `.crate` archives and validates their normalized manifests
#      (all internal dependencies must use the current workspace version);
#   3. rewrites the extracted manifests to point at sibling extracted crates and
#      rewrites the consumer fixtures to use those extracted crates;
#   4. runs each fixture's tests; and
#   5. generates and typechecks/runs the fullstack TypeScript client with the
#      repository's `packages/client` tooling.
#
# The checked-in fixtures keep path dependencies so they can be exercised
# directly during development. This gate replaces those paths, in a temporary
# copy only, with unpacked package artifacts. No package is published.
#
# External-service assertions in the PostgreSQL+Redis fixture skip cleanly
# unless `KELDSTONE_TEST_POSTGRES_URL` and `KELDSTONE_REDIS_URL` are set.

set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"

offline=0
skip_ts=0
keep_tmp=0

usage() {
    cat <<'EOF'
Usage: scripts/test-consumers.sh [options]

Options:
  --offline   Pass --offline to Cargo commands. The local crates are still
              consumed from unpacked package artifacts; the Cargo cache must
              already contain the third-party dependency graph.
  --skip-ts   Skip the fullstack TypeScript consumer. The Rust consumers and
              packaging checks still run.
  --keep-tmp  Keep the temporary directory and print its path for debugging.
  -h, --help  Show this help.

Environment for live service assertions in the PostgreSQL+Redis fixture:
  KELDSTONE_TEST_POSTGRES_URL  PostgreSQL URL (the fixture creates fixed-schema tables)
  KELDSTONE_REDIS_URL          Redis URL (tests use an isolated key prefix)
EOF
}

while (($# > 0)); do
    case "$1" in
        --offline)
            offline=1
            ;;
        --skip-ts)
            skip_ts=1
            ;;
        --keep-tmp)
            keep_tmp=1
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "test-consumers: unknown argument: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

for tool in cargo python3; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "test-consumers: required tool not found: $tool" >&2
        exit 127
    fi
done

if [[ "$skip_ts" -eq 0 ]]; then
    for tool in node pnpm; do
        if ! command -v "$tool" >/dev/null 2>&1; then
            echo "test-consumers: required tool not found: $tool (use --skip-ts to skip the TypeScript consumer)" >&2
            exit 127
        fi
    done
    if [[ ! -d "$root/packages/client/node_modules" ]]; then
        echo "test-consumers: packages/client/node_modules is missing; run 'pnpm install --frozen-lockfile' first" >&2
        exit 1
    fi
    if [[ ! -x "$root/packages/client/node_modules/.bin/tsc" ]]; then
        echo "test-consumers: packages/client/node_modules/.bin/tsc is missing; run 'pnpm install --frozen-lockfile' first" >&2
        exit 1
    fi
    node_major=$(node -p 'Number(process.versions.node.split(".")[0])')
    if ((node_major < 22)); then
        echo "test-consumers: the TypeScript consumer requires Node.js 22 or newer (found $node_major)" >&2
        exit 1
    fi
fi

target_dir="${CARGO_TARGET_DIR:-$root/target}"
if [[ "$target_dir" != /* ]]; then
    target_dir="$root/$target_dir"
fi
export CARGO_TARGET_DIR="$target_dir"
mkdir -p "$target_dir"

cargo_flags=""
if [[ "$offline" -eq 1 ]]; then
    cargo_flags="--offline"
fi

crates=()
while IFS= read -r crate; do
    if [[ -n "$crate" ]]; then
        crates+=("$crate")
    fi
done < <(python3 scripts/release_order.py)
if ((${#crates[@]} == 0)); then
    echo "test-consumers: no publishable crates were reported by scripts/release_order.py" >&2
    exit 1
fi

tmp=$(mktemp -d "${TMPDIR:-/tmp}/keldstone-consumers.XXXXXX")
cleanup() {
    if [[ "$keep_tmp" -eq 1 ]]; then
        echo "test-consumers: kept temporary directory: $tmp"
    else
        rm -rf -- "$tmp"
    fi
}
trap cleanup EXIT

echo "==> Packaging ${#crates[@]} publishable crates"
# Resolve local optional dependencies through the workspace while packaging.
# Cargo's package preparation still normalizes the dependency entries in the
# archive to registry requirements; the patch only keeps pre-publication
# packaging (and --offline runs) from consulting crates.io for this release.
package_patch_config="$tmp/package-patches.toml"
{
    printf '[patch.crates-io]\n'
    for crate in "${crates[@]}"; do
        printf '%s = { path = "%s" }\n' "$crate" "$root/crates/$crate"
    done
} >"$package_patch_config"
for crate in "${crates[@]}"; do
    printf '  %s\n' "$crate"
    cargo package --no-verify --locked --allow-dirty --quiet $cargo_flags \
        --config "$package_patch_config" -p "$crate"
done

echo "==> Unpacking packaged crates and preparing consumers"
python3 - "$root" "$tmp" "$target_dir" "${crates[@]}" <<'PY'
from __future__ import annotations

import re
import shutil
import sys
import tarfile
import tomllib
from pathlib import Path

root = Path(sys.argv[1]).resolve()
tmp = Path(sys.argv[2]).resolve()
target_dir = Path(sys.argv[3]).resolve()
crates = sys.argv[4:]


def fail(message: str) -> "NoReturn":
    print(f"test-consumers: {message}", file=sys.stderr)
    raise SystemExit(1)


def load_toml(path: Path) -> dict:
    try:
        return tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as error:
        fail(f"cannot read {path}: {error}")


def dependency_tables(document: dict):
    """Yield (label, table) for every Cargo dependency table."""
    for name, table in document.items():
        if name in ("dependencies", "dev-dependencies", "build-dependencies") and isinstance(table, dict):
            yield name, table
        elif isinstance(table, dict):
            yield from (
                (f"{name}.{inner_name}", inner_table)
                for inner_name, inner_table in dependency_tables(table)
            )


def local_dependencies(document: dict, local_names: set[str]):
    """Yield (table_label, dependency_key, package_name, spec) for local deps."""
    for label, table in dependency_tables(document):
        for key, spec in table.items():
            if not isinstance(spec, dict):
                continue
            package = spec.get("package", key)
            if package in local_names:
                yield label, key, package, spec


def collect_expected_paths(fixture_dir: Path, document: dict, local_names: set[str], version: str) -> dict[str, str]:
    expected: dict[str, str] = {}
    for label, table in dependency_tables(document):
        for key, spec in table.items():
            if isinstance(spec, dict) and "path" in spec:
                package = spec.get("package", key)
                if package not in local_names:
                    fail(
                        f"{fixture_dir / 'Cargo.toml'}: path dependency {label}.{key} "
                        f"({package}) is not a publishable workspace crate"
                    )
    for label, key, package, spec in local_dependencies(document, local_names):
        if spec.get("version") != version:
            fail(
                f"{fixture_dir / 'Cargo.toml'}: {label}.{key} must require the workspace "
                f"version {version!r}, found {spec.get('version')!r}"
            )
        if "path" not in spec:
            fail(
                f"{fixture_dir / 'Cargo.toml'}: {label}.{key} must keep a path dependency "
                "for direct fixture runs; the packaged mode rewrites it"
            )
        source = (fixture_dir / spec["path"]).resolve()
        source_manifest = source / "Cargo.toml"
        if not source_manifest.is_file():
            fail(f"{fixture_dir / 'Cargo.toml'}: {label}.{key} path does not contain Cargo.toml: {source}")
        source_name = load_toml(source_manifest).get("package", {}).get("name")
        if source_name != package:
            fail(
                f"{fixture_dir / 'Cargo.toml'}: {label}.{key} path points at package "
                f"{source_name!r}, expected {package!r}"
            )
        expected[package] = str(tmp / "crates" / f"{package}-{version}")
    return expected


def replace_inline_path(text: str, new: str) -> str:
    updated, count = re.subn(
        r'(\bpath\s*=\s*)"[^"]*"', lambda match: f'{match.group(1)}"{new}"', text, count=1
    )
    return updated if count else text


def rewrite_fixture_manifest(text: str, expected: dict[str, str]) -> str:
    """Point fixture dependency paths at the extracted packaged crates."""
    lines = text.splitlines(keepends=True)
    output: list[str] = []
    section: str | None = None
    for line in lines:
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]") and not stripped.startswith("[["):
            section = stripped[1:-1].strip()
            output.append(line)
            continue
        if section in ("dependencies", "dev-dependencies", "build-dependencies"):
            match = re.match(r"^(\s*)([A-Za-z0-9_-]+)\s*=\s*(.+?)(\s*#.*)?$", line.rstrip("\n"))
            if match and match.group(2) in expected:
                indent, name, value = match.group(1), match.group(2), match.group(3).strip()
                target = expected[name]
                if value.startswith("{"):
                    if re.search(r'\bpath\s*=\s*"', value):
                        value = replace_inline_path(value, target)
                    else:
                        value = value[:-1].rstrip()
                        if value.endswith(","):
                            value = value[:-1].rstrip()
                        value = f'{value}, path = "{target}" }}'
                elif value.startswith('"'):
                    value = f'{{ version = {value}, path = "{target}" }}'
                else:
                    fail(f"cannot rewrite {name} dependency in {section}: {line.rstrip()}")
                output.append(f"{indent}{name} = {value}\n")
                continue
        output.append(line)
    return "".join(output)


workspace = load_toml(root / "Cargo.toml")
version = workspace["workspace"]["package"]["version"]
local_names = set(crates)

package_dir = target_dir / "package"
crates_dir = tmp / "crates"
crates_dir.mkdir(parents=True, exist_ok=True)

for crate in crates:
    artifact = package_dir / f"{crate}-{version}.crate"
    if not artifact.is_file():
        fail(f"cargo package did not create {artifact}")
    with tarfile.open(artifact, "r:gz") as archive:
        for member in archive.getmembers():
            name = Path(member.name)
            if (
                name.is_absolute()
                or ".." in name.parts
                or member.issym()
                or member.islnk()
            ):
                fail(f"unsafe path in {artifact}: {member.name}")
        try:
            archive.extractall(crates_dir, filter="data")
        except TypeError:
            # Python 3.11 does not accept a tarfile extraction filter.
            archive.extractall(crates_dir)
    crate_dir = crates_dir / f"{crate}-{version}"
    manifest_path = crate_dir / "Cargo.toml"
    manifest = load_toml(manifest_path)
    if manifest.get("package", {}).get("name") != crate:
        fail(f"{manifest_path}: package name does not match {crate}")
    if manifest.get("package", {}).get("version") != version:
        fail(f"{manifest_path}: version must be {version!r}")
    for label, key, package, spec in local_dependencies(manifest, local_names):
        if "path" in spec:
            fail(f"{manifest_path}: packaged {label}.{key} still contains a path dependency")
        if spec.get("version") != version:
            fail(
                f"{manifest_path}: packaged {label}.{key} requires {spec.get('version')!r}, "
                f"expected the current workspace version {version!r}"
            )

    original = manifest_path.read_text(encoding="utf-8")
    lines = original.splitlines(keepends=True)
    rewritten: list[str] = []
    section: str | None = None
    just_saw_section = False
    for line in lines:
        stripped = line.strip()
        header = (
            stripped[1:-1].strip()
            if stripped.startswith("[") and stripped.endswith("]") and not stripped.startswith("[[")
            else None
        )
        rewritten.append(line)
        just_saw_section = False
        if header is not None:
            section = header
            just_saw_section = True
        if just_saw_section and section:
            match = re.match(
                r"^(?:target\..*\.)?(dependencies|dev-dependencies|build-dependencies)\.([A-Za-z0-9_-]+)$",
                section,
            )
            if match and match.group(2) in local_names:
                rewritten.append(f'path = "../{match.group(2)}-{version}"\n')
    manifest_path.write_text("".join(rewritten), encoding="utf-8")
    check = load_toml(manifest_path)
    for label, key, package, spec in local_dependencies(check, local_names):
        expected_path = (crate_dir / ".." / f"{package}-{version}").resolve()
        actual = (crate_dir / spec.get("path", "")).resolve()
        if actual != expected_path:
            fail(
                f"{manifest_path}: failed to rewrite {label}.{key} to {expected_path}; "
                "packaged manifests must use per-dependency tables"
            )

fixtures = sorted((root / "fixtures" / "consumers").glob("*/Cargo.toml"))
if not fixtures:
    fail("no consumer fixtures found under fixtures/consumers")

consumers_dir = tmp / "consumers"
for fixture_manifest in fixtures:
    fixture_dir = fixture_manifest.parent
    name = fixture_dir.name
    document = load_toml(fixture_manifest)
    expected = collect_expected_paths(fixture_dir, document, local_names, version)
    destination = consumers_dir / name
    shutil.copytree(
        fixture_dir,
        destination,
        ignore=shutil.ignore_patterns(
            "target",
            "Cargo.lock",
            "node_modules",
            "out",
            "api-client.ts",
        ),
    )
    copied_manifest = destination / "Cargo.toml"
    copied_manifest.write_text(
        rewrite_fixture_manifest(copied_manifest.read_text(encoding="utf-8"), expected),
        encoding="utf-8",
    )
    rewritten = load_toml(copied_manifest)
    for label, key, package, spec in local_dependencies(rewritten, local_names):
        actual = Path(spec.get("path", "")).resolve()
        if actual != Path(expected[package]):
            fail(
                f"{copied_manifest}: failed to point {label}.{key} at the extracted package "
                f"{expected[package]}"
            )
    print(f"  {name}: {len(expected)} packaged local dependencies")

print(f"  {len(crates)} package archives unpacked for workspace version {version}")
PY

echo "==> Running packaged consumer tests"
echo "    (PostgreSQL/Redis assertions run only when KELDSTONE_TEST_POSTGRES_URL and KELDSTONE_REDIS_URL are set)"
shopt -s nullglob
fixture_manifests=("$tmp"/consumers/*/Cargo.toml)
shopt -u nullglob
if ((${#fixture_manifests[@]} == 0)); then
    echo "test-consumers: no prepared consumers found" >&2
    exit 1
fi
for manifest in "${fixture_manifests[@]}"; do
    fixture=$(basename "$(dirname "$manifest")")
    echo "  cargo test ($fixture)"
    cargo test --manifest-path "$manifest" $cargo_flags
done

if [[ "$skip_ts" -eq 1 ]]; then
    echo "==> Skipping fullstack TypeScript consumer (--skip-ts)"
else
    echo "==> Building the keldstone-client package"
    pnpm --filter keldstone-client build

    ts_fixture="$tmp/consumers/fullstack-ts"
    ts_client="$ts_fixture/client"
    ts_manifest="$ts_fixture/Cargo.toml"
    client_cli="$root/packages/client/dist/cli.js"
    if [[ ! -f "$client_cli" ]]; then
        echo "test-consumers: pnpm build did not produce $client_cli" >&2
        exit 1
    fi

    echo "==> Exporting contract manifest and generating the TypeScript client"
    cargo run --quiet --manifest-path "$ts_manifest" --bin export $cargo_flags \
        -- --manifest-v2 >"$ts_client/manifest.json"
    node "$client_cli" "$ts_client/manifest.json" "$ts_client/api-client.ts"
    node "$client_cli" "$ts_client/manifest.json" "$ts_client/api-client.check.ts"
    if ! cmp -s "$ts_client/api-client.ts" "$ts_client/api-client.check.ts"; then
        echo "test-consumers: generated TypeScript client is not deterministic" >&2
        exit 1
    fi
    rm -f "$ts_client/api-client.check.ts"

    mkdir -p "$ts_client/node_modules"
    ln -sfn "$root/packages/client" "$ts_client/node_modules/keldstone-client"
    ln -sfn "$root/packages/client/node_modules/@types" "$ts_client/node_modules/@types"

    echo "==> Typechecking the generated client and consumer program"
    "$root/packages/client/node_modules/.bin/tsc" -p "$ts_client/tsconfig.json"

    echo "==> Building and running the Rust API for the TypeScript consumer"
    cargo build --quiet --manifest-path "$ts_manifest" --bin fullstack-ts-consumer $cargo_flags
    server_bin="$target_dir/debug/fullstack-ts-consumer"
    if [[ ! -x "$server_bin" ]]; then
        echo "test-consumers: expected fixture server binary at $server_bin" >&2
        exit 1
    fi
    (
        cd "$ts_client"
        KELDSTONE_CONSUMER_SERVER="$server_bin" node --test runtime.test.mjs
    )
fi

echo "consumer acceptance checks passed"
