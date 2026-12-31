#!/usr/bin/env python3
"""Verify that a release tag matches the checked-out tree.

The release workflow is deliberately conservative: a tag must be an actual git
tag (not merely a branch name that looks like one), and every publishable
workspace crate must carry the exact version encoded by the tag. The npm
packages are versioned independently and are checked when they are packed.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from release_order import (  # noqa: E402
    ROOT,
    ReleaseOrderError,
    load_metadata,
    publishable_package_map,
)

TAG_PATTERN = re.compile(
    r"^v(?P<version>"
    r"(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)"
    r"(?:-[0-9A-Za-z.-]+)?"
    r"(?:\+[0-9A-Za-z.-]+)?"
    r")$"
)


class ReleaseTagError(RuntimeError):
    """The tag cannot be used for a safe release."""


def git(root: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", "-C", str(root), *args],
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )


def verify_git_tag(root: Path, tag: str) -> None:
    tag_check = git(root, "rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}")
    if tag_check.returncode != 0:
        raise ReleaseTagError(
            f"`{tag}` is not a git tag in this checkout; create and push the "
            "tag before publishing."
        )
    head_check = git(root, "rev-parse", "HEAD")
    if head_check.returncode != 0:
        raise ReleaseTagError(f"cannot determine the checked-out commit: {head_check.stderr.strip()}")
    tag_commit = tag_check.stdout.strip()
    head_commit = head_check.stdout.strip()
    if tag_commit != head_commit:
        raise ReleaseTagError(
            f"HEAD ({head_commit}) does not match tag {tag} ({tag_commit}); "
            "check out the release tag before publishing."
        )


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Verify that the release tag matches HEAD and every publishable "
            "workspace crate version."
        )
    )
    parser.add_argument(
        "--tag",
        required=True,
        help="release tag, for example v1.5.1",
    )
    parser.add_argument(
        "--manifest-path",
        type=Path,
        default=ROOT / "Cargo.toml",
        help="path to the workspace Cargo.toml (default: %(default)s)",
    )
    parser.add_argument(
        "--skip-git-check",
        action="store_true",
        help=(
            "skip the git tag/HEAD check (for local dry runs of the version "
            "check only)"
        ),
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    match = TAG_PATTERN.fullmatch(args.tag)
    if match is None:
        print(
            f"verify_release_tag: error: tag `{args.tag}` must look like "
            "vMAJOR.MINOR.PATCH (with optional pre-release/build metadata).",
            file=sys.stderr,
        )
        return 2

    expected_version = match.group("version")
    manifest_path = args.manifest_path.resolve()

    try:
        if not args.skip_git_check:
            verify_git_tag(manifest_path.parent, args.tag)
        metadata = load_metadata(manifest_path)
        publishable = publishable_package_map(metadata)
        if not publishable:
            raise ReleaseTagError("the workspace has no publishable crates")
        mismatches = [
            f"{name}={package['version']}"
            for name, package in sorted(publishable.items())
            if package["version"] != expected_version
        ]
        if mismatches:
            raise ReleaseTagError(
                f"tag {args.tag} expects version {expected_version}, but "
                f"publishable crates differ: {', '.join(mismatches)}"
            )
    except (ReleaseOrderError, ReleaseTagError) as exc:
        print(f"verify_release_tag: error: {exc}", file=sys.stderr)
        return 1

    print(
        f"release tag {args.tag} matches version {expected_version} for "
        f"{len(publishable)} publishable workspace crates."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
