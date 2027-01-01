#!/usr/bin/env python3
"""Bump the shared Keldstone Rust release version across repository assets.

This updates the workspace and crate manifests, internal dependency versions,
CLI/template/fixture version literals, and current documentation snippets. It
also refreshes Cargo.lock with `cargo metadata`.

Narrative release documents still require manual review:
CHANGELOG.md, README.md, docs/release.md, docs/compatibility.md,
docs/stability.md, SECURITY.md, and docs/roadmap-*.md.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VERSION_PATTERN = re.compile(
    r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$"
)
EXCLUDED_FILES = {
    "CHANGELOG.md",
    "README.md",
    "SECURITY.md",
    "Cargo.lock",
    "docs/release.md",
    "docs/compatibility.md",
    "docs/stability.md",
}
EXCLUDED_DIRS = {
    ".git",
    ".idea",
    "target",
    "node_modules",
    "corpus",
    "fuzz",
    "packages",
}


def workspace_version() -> str:
    with (ROOT / "Cargo.toml").open("rb") as manifest:
        data = tomllib.load(manifest)
    version = data.get("workspace", {}).get("package", {}).get("version")
    if not isinstance(version, str):
        raise SystemExit("workspace Cargo.toml has no [workspace.package] version")
    return version


def iter_text_files():
    for path in ROOT.rglob("*"):
        if not path.is_file():
            continue
        relative = path.relative_to(ROOT)
        if any(part in EXCLUDED_DIRS for part in relative.parts):
            continue
        relative_text = relative.as_posix()
        if relative_text in EXCLUDED_FILES:
            continue
        if relative_text.startswith("docs/adr/") or relative_text.startswith("docs/roadmap-"):
            continue
        try:
            yield path, path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue


def main() -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Bump the shared Keldstone Rust version in manifests, CLI/template "
            "assets, fixtures, scripts, and current documentation snippets."
        )
    )
    parser.add_argument("version", help="new shared version (for example 1.5.2)")
    parser.add_argument(
        "--no-lock",
        action="store_true",
        help="do not run `cargo metadata` to refresh Cargo.lock",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="show files that would change without writing anything",
    )
    args = parser.parse_args()

    new_version = args.version.strip()
    if not VERSION_PATTERN.fullmatch(new_version):
        print(
            "bump-version: expected a Cargo-compatible SemVer version such as 1.5.2",
            file=sys.stderr,
        )
        return 2
    current_version = workspace_version()
    if current_version == new_version:
        print(f"bump-version: workspace is already at {new_version}", file=sys.stderr)
        return 1

    escaped_current = current_version.replace(".", r"\.")
    escaped_new = new_version.replace(".", r"\.")
    changed: list[Path] = []
    for path, text in iter_text_files():
        updated = text.replace(current_version, new_version)
        if escaped_current != current_version:
            updated = updated.replace(escaped_current, escaped_new)
        if updated == text:
            continue
        changed.append(path.relative_to(ROOT))
        if not args.dry_run:
            path.write_text(updated, encoding="utf-8")

    for path in changed:
        print(path.as_posix())
    if args.dry_run:
        print(f"bump-version: would update {len(changed)} files")
        return 0
    if not changed:
        print(
            f"bump-version: no files referenced {current_version}; check the tree",
            file=sys.stderr,
        )
        return 1

    if not args.no_lock:
        completed = subprocess.run(
            ["cargo", "metadata", "--format-version", "1"],
            cwd=ROOT,
            stdout=subprocess.DEVNULL,
        )
        if completed.returncode != 0:
            print(
                "bump-version: manifests changed but cargo metadata failed; "
                "refresh Cargo.lock before releasing",
                file=sys.stderr,
            )
            return completed.returncode

    print(
        f"bump-version: updated {len(changed)} files from {current_version} "
        f"to {new_version}. Update CHANGELOG.md, README.md, docs/release.md, "
        "docs/compatibility.md, docs/stability.md, SECURITY.md, and the "
        "release roadmap manually."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
