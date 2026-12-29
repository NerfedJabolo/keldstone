#!/usr/bin/env python3
"""Compute the safe publish order for Keldstone's publishable crates.

The order comes from ``cargo metadata`` so it cannot drift from the manifests.
Every publishable workspace member (one that is not marked ``publish = false``)
is included. Workspace dependencies of each kind create ordering edges:

* normal, build, and optional dependencies (the optional ones are absent from
  the default ``cargo metadata`` resolve graph, so they are read from the
  package manifests);
* versioned dev-dependencies, because crates.io resolves those when a crate is
  published. Path-only dev-dependencies are stripped from the packaged manifest
  and therefore do not impose an order.

By default the script prints package names, one per line. Use ``--check-doc``
to keep the snapshot in ``docs/release.md`` in sync with the manifests.
"""

from __future__ import annotations

import argparse
import heapq
import json
import subprocess
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
RELEASE_ORDER_START = "<!-- release-order:start -->"
RELEASE_ORDER_END = "<!-- release-order:end -->"


class ReleaseOrderError(RuntimeError):
    """A problem that prevents computing a trustworthy release order."""


def load_metadata(manifest_path: Path) -> dict[str, Any]:
    """Load locked Cargo metadata for the workspace members at *manifest_path*.

    ``--no-deps`` is deliberate: every declared dependency (including optional
    and path dependencies) is present in each package's metadata, while
    avoiding a resolution of the third-party dependency graph. The publish
    order only depends on workspace members and their own manifests.
    """
    cmd = [
        "cargo",
        "metadata",
        "--no-deps",
        "--format-version",
        "1",
        "--locked",
        "--manifest-path",
        str(manifest_path),
    ]
    proc = subprocess.run(
        cmd,
        cwd=manifest_path.parent,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if proc.returncode != 0:
        detail = proc.stderr.strip() or proc.stdout.strip()
        raise ReleaseOrderError(
            "`cargo metadata --locked` failed. Refresh Cargo.lock for this "
            f"release before computing the publish order.\n{detail}"
        )
    try:
        return json.loads(proc.stdout)
    except json.JSONDecodeError as exc:  # pragma: no cover - defensive
        raise ReleaseOrderError(f"`cargo metadata` returned invalid JSON: {exc}") from exc


def workspace_packages(metadata: dict[str, Any]) -> list[dict[str, Any]]:
    """Return metadata entries for workspace members only."""
    member_ids = set(metadata.get("workspace_members", []))
    return [
        package
        for package in metadata.get("packages", [])
        if package.get("id") in member_ids
    ]


def is_publishable(package: dict[str, Any]) -> bool:
    """Whether Cargo is allowed to publish this workspace package."""
    publish = package.get("publish")
    # Cargo omits `publish` for normal crates and reports `publish = false` as
    # an empty list. A non-empty list restricts publishing to those registries
    # but is still publishable.
    return publish is None or len(publish) > 0


def publishable_package_map(metadata: dict[str, Any]) -> dict[str, dict[str, Any]]:
    """Map package name to metadata for publishable workspace members."""
    return {
        package["name"]: package
        for package in workspace_packages(metadata)
        if is_publishable(package)
    }


def _resolve_workspace_dependency(
    dependency: dict[str, Any],
    by_name: dict[str, dict[str, Any]],
    by_dir: dict[Path, dict[str, Any]],
) -> dict[str, Any] | None:
    """Resolve a metadata dependency to a workspace member, if it is one."""
    path = dependency.get("path")
    if path:
        resolved = by_dir.get(Path(path).resolve())
        if resolved is not None:
            return resolved
        # A path dependency outside the workspace cannot be ordered with it.
        return None
    return by_name.get(dependency.get("name", ""))


def _dependency_graph(metadata: dict[str, Any]) -> dict[str, set[str]]:
    """Return ``crate -> workspace crates that must be published first``."""
    all_packages = workspace_packages(metadata)
    by_name = {package["name"]: package for package in all_packages}
    by_dir: dict[Path, dict[str, Any]] = {}
    for package in all_packages:
        try:
            manifest = Path(package["manifest_path"]).resolve()
        except (KeyError, OSError):
            continue
        by_dir[manifest.parent] = package

    publishable = publishable_package_map(metadata)
    graph: dict[str, set[str]] = {name: set() for name in publishable}

    for package in publishable.values():
        for dependency in package.get("dependencies", []):
            kind = dependency.get("kind") or "normal"
            # Cargo removes versionless path dev-dependencies from the packaged
            # manifest, so they do not need to exist on crates.io first.
            if kind == "dev" and dependency.get("path") and dependency.get("req") in (None, "*"):
                continue

            target = _resolve_workspace_dependency(dependency, by_name, by_dir)
            if target is None:
                continue

            if target["name"] not in publishable:
                optional = ", optional" if dependency.get("optional") else ""
                raise ReleaseOrderError(
                    f"publishable crate `{package['name']}` depends on "
                    f"non-publishable workspace crate `{target['name']}` "
                    f"({kind}{optional}); remove that dependency or make "
                    "the target publishable."
                )

            graph[package["name"]].add(target["name"])

    return graph


def _find_cycle(graph: dict[str, set[str]]) -> list[str] | None:
    """Return one dependency cycle as ``[a, b, ..., a]``, if one exists."""
    state: dict[str, int] = {name: 0 for name in graph}  # 0 new, 1 active, 2 done
    stack: list[str] = []
    positions: dict[str, int] = {}

    def visit(node: str) -> list[str] | None:
        state[node] = 1
        positions[node] = len(stack)
        stack.append(node)
        for dependency in sorted(graph[node]):
            if state[dependency] == 0:
                found = visit(dependency)
                if found is not None:
                    return found
            elif state[dependency] == 1:
                return stack[positions[dependency] :] + [dependency]
        stack.pop()
        positions.pop(node, None)
        state[node] = 2
        return None

    for node in sorted(graph):
        if state[node] == 0:
            found = visit(node)
            if found is not None:
                return found
    return None


def compute_order_from_metadata(metadata: dict[str, Any]) -> list[str]:
    """Topologically sort publishable crates, dependencies first.

    Ties are broken alphabetically so the output is deterministic.
    """
    graph = _dependency_graph(metadata)
    dependents: dict[str, list[str]] = {name: [] for name in graph}
    indegree: dict[str, int] = {}

    for crate, dependencies in graph.items():
        indegree[crate] = len(dependencies)
        for dependency in dependencies:
            dependents[dependency].append(crate)

    ready = [crate for crate, count in indegree.items() if count == 0]
    heapq.heapify(ready)
    order: list[str] = []

    while ready:
        crate = heapq.heappop(ready)
        order.append(crate)
        for dependent in dependents[crate]:
            indegree[dependent] -= 1
            if indegree[dependent] == 0:
                heapq.heappush(ready, dependent)

    if len(order) != len(graph):
        cycle = _find_cycle(graph)
        description = (
            " -> ".join(cycle)
            if cycle
            else ", ".join(sorted(crate for crate, count in indegree.items() if count > 0))
        )
        raise ReleaseOrderError(
            "workspace dependency cycle prevents a safe publish order: "
            f"{description}. Each crate depends on the next; break the cycle "
            "before releasing."
        )

    return order


def compute_release_order(manifest_path: Path) -> list[str]:
    """Load metadata and return the deterministic publish order."""
    return compute_order_from_metadata(load_metadata(manifest_path))


def check_release_order_doc(path: Path, order: list[str]) -> None:
    """Verify the generated snapshot between the documented markers."""
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise ReleaseOrderError(f"cannot read release-order documentation {path}: {exc}") from exc

    if RELEASE_ORDER_START not in text or RELEASE_ORDER_END not in text:
        raise ReleaseOrderError(
            f"{path} does not contain the release-order markers "
            f"`{RELEASE_ORDER_START}` and `{RELEASE_ORDER_END}`."
        )
    start = text.index(RELEASE_ORDER_START) + len(RELEASE_ORDER_START)
    end = text.index(RELEASE_ORDER_END, start)
    if end == -1:
        raise ReleaseOrderError(f"{path} has an unterminated release-order section.")

    documented: list[str] = []
    for raw_line in text[start:end].splitlines():
        line = raw_line.strip()
        if not line or line.startswith("```"):
            continue
        documented.append(line)

    if documented == order:
        return

    for index, (actual, expected) in enumerate(zip(documented, order), start=1):
        if actual != expected:
            raise ReleaseOrderError(
                f"{path}: release order differs at position {index}: "
                f"documented `{actual}`, Cargo metadata requires `{expected}`."
            )
    raise ReleaseOrderError(
        f"{path}: release order has {len(documented)} entries but Cargo "
        f"metadata has {len(order)} publishable crates. Regenerate the "
        "snapshot with `python3 scripts/release_order.py`."
    )


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Print Keldstone's publishable workspace crates in dependency order. "
            "Names are emitted one per line."
        )
    )
    parser.add_argument(
        "--manifest-path",
        type=Path,
        default=ROOT / "Cargo.toml",
        help="path to the workspace Cargo.toml (default: %(default)s)",
    )
    parser.add_argument(
        "--check-doc",
        metavar="PATH",
        type=Path,
        help=(
            "also verify that the fenced release-order snapshot between the "
            "release-order markers in PATH matches Cargo metadata"
        ),
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        metadata = load_metadata(args.manifest_path.resolve())
        order = compute_order_from_metadata(metadata)
        if args.check_doc is not None:
            check_release_order_doc(args.check_doc, order)
    except ReleaseOrderError as exc:
        print(f"release_order: error: {exc}", file=sys.stderr)
        return 1

    if order:
        print("\n".join(order))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
