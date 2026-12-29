#!/usr/bin/env python3
"""Generate a lightweight CycloneDX 1.5 SBOM from Cargo metadata.

This intentionally uses only the Rust toolchain and Python's standard library:
the license inventory comes from each Cargo package's ``license`` field, hashes
come from ``Cargo.lock``, and the dependency graph comes from
``cargo metadata``. If a fully tooled SBOM is required later, this output can
be replaced by ``cargo cyclonedx`` without changing the release workflow's
artifact names.

The SBOM also records release provenance (tag, git commit, and GitHub run
identifiers when present) in ``metadata.properties``.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tomllib
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from release_order import (  # noqa: E402
    ROOT,
    ReleaseOrderError,
    is_publishable,
    workspace_packages,
)


class SbomError(RuntimeError):
    """The SBOM could not be assembled."""


def load_full_metadata(manifest_path: Path) -> dict[str, Any]:
    """Load the resolved dependency graph with locked metadata."""
    command = [
        "cargo",
        "metadata",
        "--format-version",
        "1",
        "--locked",
        "--manifest-path",
        str(manifest_path),
    ]
    proc = subprocess.run(
        command,
        cwd=manifest_path.parent,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if proc.returncode != 0:
        detail = proc.stderr.strip() or proc.stdout.strip()
        raise SbomError(
            "`cargo metadata --locked` failed; refresh Cargo.lock before "
            f"generating release artifacts.\n{detail}"
        )
    try:
        return json.loads(proc.stdout)
    except json.JSONDecodeError as exc:  # pragma: no cover - defensive
        raise SbomError(f"`cargo metadata` returned invalid JSON: {exc}") from exc


def _lock_checksums(root: Path) -> dict[tuple[str, str], str]:
    lock_path = root / "Cargo.lock"
    try:
        lock = tomllib.loads(lock_path.read_text(encoding="utf-8"))
    except OSError as exc:
        raise SbomError(f"cannot read {lock_path}: {exc}") from exc
    except tomllib.TOMLDecodeError as exc:
        raise SbomError(f"cannot parse {lock_path}: {exc}") from exc
    checksums: dict[tuple[str, str], str] = {}
    for package in lock.get("package", []):
        checksum = package.get("checksum")
        if checksum:
            checksums[(package["name"], package["version"])] = checksum
    return checksums


def _workspace_version(root: Path, metadata: dict[str, Any]) -> str | None:
    manifest = root / "Cargo.toml"
    try:
        root_data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError):
        root_data = {}
    version = (
        root_data.get("workspace", {})
        .get("package", {})
        .get("version")
    )
    if isinstance(version, str):
        return version
    versions = Counter(package["version"] for package in workspace_packages(metadata))
    if len(versions) == 1:
        return next(iter(versions))
    return None


def _git_commit(root: Path) -> str | None:
    proc = subprocess.run(
        ["git", "-C", str(root), "rev-parse", "HEAD"],
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )
    if proc.returncode == 0:
        return proc.stdout.strip()
    return None


def _timestamp() -> str:
    source_date_epoch = os.environ.get("SOURCE_DATE_EPOCH")
    if source_date_epoch:
        try:
            moment = datetime.fromtimestamp(int(source_date_epoch), tz=timezone.utc)
            return moment.strftime("%Y-%m-%dT%H:%M:%SZ")
        except (ValueError, OverflowError, OSError):
            pass
    return datetime.now(tz=timezone.utc).replace(microsecond=0).strftime("%Y-%m-%dT%H:%M:%SZ")


def _component_ref(package: dict[str, Any]) -> str:
    return f"pkg:cargo/{package['name']}@{package['version']}"


def _component(
    package: dict[str, Any],
    *,
    workspace_member: bool,
    checksum: str | None,
) -> dict[str, Any]:
    ref = _component_ref(package)
    component: dict[str, Any] = {
        "type": "library",
        "bom-ref": ref,
        "name": package["name"],
        "version": package["version"],
        "purl": ref,
    }

    license_text = package.get("license")
    if isinstance(license_text, str) and license_text.strip():
        component["licenses"] = [{"license": {"name": license_text.strip()}}]

    if checksum:
        component["hashes"] = [{"alg": "SHA-256", "content": checksum}]

    references: list[dict[str, str]] = []
    repository = package.get("repository")
    if isinstance(repository, str) and repository.strip():
        references.append({"type": "vcs", "url": repository.strip()})
    if package.get("source"):
        references.append(
            {
                "type": "distribution",
                "url": (
                    f"https://crates.io/crates/{package['name']}/"
                    f"{package['version']}"
                ),
            }
        )
    if references:
        component["externalReferences"] = references

    properties = []
    if workspace_member:
        properties.append({"name": "keldstone:workspace", "value": "true"})
        properties.append(
            {
                "name": "keldstone:publishable",
                "value": "true" if is_publishable(package) else "false",
            }
        )
    if properties:
        component["properties"] = properties
    return component


def build_sbom(
    metadata: dict[str, Any],
    root: Path,
    *,
    tag: str | None = None,
    commit: str | None = None,
) -> dict[str, Any]:
    """Build a CycloneDX 1.5 document from full Cargo metadata."""
    checksums = _lock_checksums(root)
    workspace_ids = set(metadata.get("workspace_members", []))
    workspace_version = _workspace_version(root, metadata)
    commit = commit or os.environ.get("GITHUB_SHA") or _git_commit(root)
    tag = tag or os.environ.get("RELEASE_TAG") or None

    packages = sorted(
        metadata.get("packages", []),
        key=lambda package: (
            package["name"],
            package["version"],
            package.get("id", ""),
        ),
    )
    components = []
    id_to_ref: dict[str, str] = {}
    for package in packages:
        component = _component(
            package,
            workspace_member=package.get("id") in workspace_ids,
            checksum=checksums.get((package["name"], package["version"])),
        )
        components.append(component)
        id_to_ref[package["id"]] = component["bom-ref"]

    dependencies = []
    for node in sorted(
        metadata.get("resolve", {}).get("nodes", []),
        key=lambda node: id_to_ref.get(node.get("id"), ""),
    ):
        ref = id_to_ref.get(node.get("id"))
        if ref is None:
            continue
        depends_on = sorted(
            {
                id_to_ref[dependency["pkg"]]
                for dependency in node.get("deps", [])
                if dependency.get("pkg") in id_to_ref
            }
        )
        entry: dict[str, Any] = {"ref": ref}
        if depends_on:
            entry["dependsOn"] = depends_on
        dependencies.append(entry)

    properties: list[dict[str, str]] = []

    def add_property(name: str, value: str | None) -> None:
        if value:
            properties.append({"name": name, "value": str(value)})

    add_property("keldstone:release_tag", tag)
    add_property("keldstone:git_commit", commit)
    add_property("keldstone:workspace_version", workspace_version)
    for environment_name, property_name in (
        ("GITHUB_REPOSITORY", "keldstone:github_repository"),
        ("GITHUB_WORKFLOW", "keldstone:github_workflow"),
        ("GITHUB_RUN_ID", "keldstone:github_run_id"),
        ("GITHUB_RUN_ATTEMPT", "keldstone:github_run_attempt"),
    ):
        add_property(property_name, os.environ.get(environment_name))
    server = os.environ.get("GITHUB_SERVER_URL")
    repository = os.environ.get("GITHUB_REPOSITORY")
    run_id = os.environ.get("GITHUB_RUN_ID")
    if server and repository and run_id:
        add_property(
            "keldstone:github_run_url",
            f"{server.rstrip('/')}/{repository}/actions/runs/{run_id}",
        )

    project_component: dict[str, Any] = {
        "type": "application",
        "bom-ref": "keldstone",
        "name": "keldstone",
        "description": "Rust-first backend HTTP framework workspace",
    }
    if workspace_version:
        project_component["version"] = workspace_version

    document: dict[str, Any] = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "timestamp": _timestamp(),
            "tools": [
                {
                    "vendor": "Keldstone",
                    "name": "keldstone-release-sbom",
                    "version": "1",
                }
            ],
            "component": project_component,
        },
        "components": components,
        "dependencies": dependencies,
    }
    if properties:
        document["metadata"]["properties"] = properties
    return document


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Generate a CycloneDX 1.5 SBOM for the Keldstone workspace."
    )
    parser.add_argument(
        "--manifest-path",
        type=Path,
        default=ROOT / "Cargo.toml",
        help="path to the workspace Cargo.toml (default: %(default)s)",
    )
    parser.add_argument(
        "--output",
        type=Path,
        help="write the BOM to this path instead of stdout",
    )
    parser.add_argument(
        "--tag",
        help="release tag to record in metadata properties",
    )
    parser.add_argument(
        "--commit",
        help="git commit to record in metadata properties",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    manifest_path = args.manifest_path.resolve()
    try:
        metadata = load_full_metadata(manifest_path)
        document = build_sbom(
            metadata,
            manifest_path.parent,
            tag=args.tag,
            commit=args.commit,
        )
    except (ReleaseOrderError, SbomError) as exc:
        print(f"release_sbom: error: {exc}", file=sys.stderr)
        return 1

    text = json.dumps(document, indent=2, sort_keys=True) + "\n"
    if args.output:
        try:
            args.output.write_text(text, encoding="utf-8")
        except OSError as exc:
            print(f"release_sbom: error: cannot write {args.output}: {exc}", file=sys.stderr)
            return 1
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
