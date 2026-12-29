#!/usr/bin/env python3
"""Build the release artifact bundle and checksums.

The bundle contains:

* ``release-order.txt``: the computed Rust publish order;
* one ``.crate`` file per publishable workspace crate (``cargo package
  --no-verify --locked``);
* ``keldstone-client-*.tgz`` and ``keldstone-node-*.tgz`` npm tarballs, plus
  ``keldstone-node-native-*.tgz`` only when ``--include-native`` is passed;
* ``keldstone-sbom.json``: the Cargo metadata/CDX license inventory;
* ``SHA256SUMS``: checksums for every other file in the bundle.

This script never publishes anything. It refuses to write into a non-empty
directory so stale artifacts cannot be mistaken for the current release. Run
``pnpm install --frozen-lockfile`` first when npm artifacts are requested, and
use a clean release tag checkout (the ``--allow-dirty`` flag exists only for
local dry runs).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shlex
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from release_order import (  # noqa: E402
    ROOT,
    ReleaseOrderError,
    compute_order_from_metadata,
    load_metadata,
    publishable_package_map,
)
from release_sbom import (  # noqa: E402
    SbomError,
    build_sbom,
    load_full_metadata,
)

NPM_PACKAGES = ("keldstone-client", "keldstone-node")
NPM_NATIVE_PACKAGE = "keldstone-node-native"


class ArtifactError(RuntimeError):
    """The artifact bundle could not be assembled safely."""


def run(command: list[str], root: Path) -> None:
    print(f"+ {shlex.join(command)}", flush=True)
    proc = subprocess.run(command, cwd=root)
    if proc.returncode != 0:
        raise ArtifactError(
            f"command failed with exit {proc.returncode}: {shlex.join(command)}"
        )


def prepare_output_dir(output_dir: Path) -> None:
    if output_dir.exists():
        if not output_dir.is_dir():
            raise ArtifactError(f"output path is not a directory: {output_dir}")
        if any(output_dir.iterdir()):
            raise ArtifactError(
                f"output directory is not empty: {output_dir}. Remove it or "
                "choose a fresh directory so stale artifacts are not hashed."
            )
    output_dir.mkdir(parents=True, exist_ok=True)


def sha256_checksums(output_dir: Path) -> None:
    files = sorted(
        path
        for path in output_dir.iterdir()
        if path.is_file() and path.name != "SHA256SUMS"
    )
    lines = []
    for path in files:
        digest = hashlib.sha256()
        with path.open("rb") as handle:
            for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                digest.update(chunk)
        lines.append(f"{digest.hexdigest()}  {path.name}")
    (output_dir / "SHA256SUMS").write_text("\n".join(lines) + "\n", encoding="utf-8")


def package_rust_crates(
    metadata: dict[str, Any],
    order: list[str],
    packages: dict[str, dict[str, Any]],
    output_dir: Path,
    root: Path,
    *,
    allow_dirty: bool,
) -> list[str]:
    target_dir = Path(metadata["target_directory"])
    package_dir = target_dir / "package"
    artifacts: list[str] = []
    for crate in order:
        version = packages[crate]["version"]
        command = [
            "cargo",
            "package",
            "--locked",
            "--no-verify",
            "-p",
            crate,
            "--manifest-path",
            str(Path(metadata["workspace_root"]) / "Cargo.toml"),
        ]
        if allow_dirty:
            command.append("--allow-dirty")
        run(command, root)
        tarball = package_dir / f"{crate}-{version}.crate"
        if not tarball.is_file():
            raise ArtifactError(f"cargo package did not create {tarball}")
        shutil.copy2(tarball, output_dir / tarball.name)
        artifacts.append(tarball.name)
    return artifacts


def _package_version(name: str, root: Path) -> str:
    directory = {
        "keldstone-client": "client",
        "keldstone-node": "node",
        "keldstone-node-native": "node-native",
    }[name]
    manifest = root / "packages" / directory / "package.json"
    try:
        data = json.loads(manifest.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise ArtifactError(f"cannot read {manifest}: {exc}") from exc
    version = data.get("version")
    if not isinstance(version, str):
        raise ArtifactError(f"{manifest} has no string version")
    return version


def package_npm_packages(
    output_dir: Path,
    root: Path,
    *,
    include_native: bool,
) -> list[str]:
    if shutil.which("pnpm") is None:
        raise ArtifactError("pnpm is required to build npm tarballs")
    if not (root / "node_modules").is_dir():
        raise ArtifactError(
            "node_modules is missing; run `pnpm install --frozen-lockfile` "
            "before building npm tarballs"
        )

    names = list(NPM_PACKAGES)
    if include_native:
        names.append(NPM_NATIVE_PACKAGE)

    for name in names:
        build_script = "build" if name != NPM_NATIVE_PACKAGE else "build:addon"
        run(["pnpm", "--filter", name, "run", build_script], root)
        run(["pnpm", "--filter", name, "pack", "--pack-destination", str(output_dir)], root)

    artifacts: list[str] = []
    for name in names:
        version = _package_version(name, root)
        pattern = f"{name}-{version}.tgz"
        if not (output_dir / pattern).is_file():
            # npm normalizes tarball names; fail loudly rather than guessing.
            matches = sorted(output_dir.glob(f"{name}-*.tgz"))
            if len(matches) != 1:
                raise ArtifactError(
                    f"expected npm tarball {pattern} for {name}, found "
                    f"{[match.name for match in matches]}"
                )
            pattern = matches[0].name
        artifacts.append(pattern)
    return artifacts


def write_release_order(output_dir: Path, order: list[str]) -> str:
    name = "release-order.txt"
    (output_dir / name).write_text("\n".join(order) + "\n", encoding="utf-8")
    return name


def write_sbom(
    manifest_path: Path,
    tag: str | None,
    output_dir: Path,
) -> str:
    metadata = load_full_metadata(manifest_path)
    document = build_sbom(metadata, manifest_path.parent, tag=tag)
    name = "keldstone-sbom.json"
    (output_dir / name).write_text(
        json.dumps(document, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    return name


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Build cargo/npm release artifacts, an SBOM, and SHA-256 checksums "
            "without publishing."
        )
    )
    parser.add_argument(
        "--manifest-path",
        type=Path,
        default=ROOT / "Cargo.toml",
        help="path to the workspace Cargo.toml (default: %(default)s)",
    )
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=ROOT / "target" / "release-artifacts",
        help="fresh output directory (default: %(default)s)",
    )
    parser.add_argument(
        "--tag",
        help="release tag recorded in the SBOM provenance properties",
    )
    parser.add_argument(
        "--allow-dirty",
        action="store_true",
        help="pass --allow-dirty to cargo package for local dry runs",
    )
    parser.add_argument(
        "--include-native",
        action="store_true",
        help="also build keldstone-node-native preview tarball (explicit opt-in)",
    )
    parser.add_argument(
        "--skip-cargo",
        action="store_true",
        help="do not build .crate package artifacts",
    )
    parser.add_argument(
        "--skip-npm",
        action="store_true",
        help="do not build npm tarballs",
    )
    parser.add_argument(
        "--skip-sbom",
        action="store_true",
        help="do not generate keldstone-sbom.json",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.include_native and args.skip_npm:
        print(
            "release_artifacts: error: --include-native cannot be used with --skip-npm",
            file=sys.stderr,
        )
        return 2

    manifest_path = args.manifest_path.resolve()
    output_dir = args.output_dir.resolve()
    try:
        metadata = load_metadata(manifest_path)
        order = compute_order_from_metadata(metadata)
        packages = publishable_package_map(metadata)
        prepare_output_dir(output_dir)

        write_release_order(output_dir, order)
        print(f"release order: {len(order)} publishable crates", flush=True)

        cargo_artifacts = []
        if not args.skip_cargo:
            cargo_artifacts = package_rust_crates(
                metadata,
                order,
                packages,
                output_dir,
                manifest_path.parent,
                allow_dirty=args.allow_dirty,
            )
            print(f"cargo artifacts: {len(cargo_artifacts)} .crate files", flush=True)

        npm_artifacts = []
        if not args.skip_npm:
            npm_artifacts = package_npm_packages(
                output_dir,
                manifest_path.parent,
                include_native=args.include_native,
            )
            print(f"npm artifacts: {', '.join(npm_artifacts)}", flush=True)

        sbom_name = None
        if not args.skip_sbom:
            sbom_name = write_sbom(manifest_path, args.tag, output_dir)
            print(f"sbom: {sbom_name}", flush=True)

        sha256_checksums(output_dir)
        print(f"checksums: {output_dir / 'SHA256SUMS'}", flush=True)
        print(f"release artifacts are ready in {output_dir}", flush=True)
    except (
        ArtifactError,
        ReleaseOrderError,
        SbomError,
        KeyError,
    ) as exc:
        print(f"release_artifacts: error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
