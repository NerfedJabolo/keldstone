#!/usr/bin/env python3
"""List publishable Keldstone crates that have a crates.io SemVer baseline.

This is the pre-publication guard for the SemVer gate. A crate that has never
been published has nothing to compare against, and asking
``cargo-semver-checks`` to check it would fail the build. Such crates are
skipped with an explicit notice; crates with a published stable release are
returned for checking. Network or index errors are *not* silently converted
into skips.

By default the selected package names are printed one per line. With
``--github-output`` the script emits ``packages=<comma-separated>`` and
``count=<n>`` for ``$GITHUB_OUTPUT`` instead.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from crates_io import RegistryError, has_published_baseline  # noqa: E402
from release_order import (  # noqa: E402
    ROOT,
    ReleaseOrderError,
    compute_order_from_metadata,
    load_metadata,
)


def log(message: str) -> None:
    print(f"semver_baseline: {message}", file=sys.stderr)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Print publishable workspace crates that have a published stable "
            "crates.io baseline."
        )
    )
    parser.add_argument(
        "--manifest-path",
        type=Path,
        default=ROOT / "Cargo.toml",
        help="path to the workspace Cargo.toml (default: %(default)s)",
    )
    parser.add_argument(
        "--github-output",
        action="store_true",
        help="emit packages/count key=value lines for $GITHUB_OUTPUT",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=20.0,
        help="per-request timeout in seconds (default: %(default)s)",
    )
    parser.add_argument(
        "--retries",
        type=int,
        default=3,
        help="sparse-index retry attempts (default: %(default)s)",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        metadata = load_metadata(args.manifest_path.resolve())
        order = compute_order_from_metadata(metadata)
        selected: list[str] = []
        for crate in order:
            if has_published_baseline(
                crate,
                timeout=args.timeout,
                retries=args.retries,
            ):
                selected.append(crate)
                log(f"baseline available: {crate}")
            else:
                log(f"skipping {crate}: no published stable crates.io baseline")
    except (ReleaseOrderError, RegistryError) as exc:
        print(f"semver_baseline: error: {exc}", file=sys.stderr)
        return 1

    if args.github_output:
        print(f"packages={','.join(selected)}")
        print(f"count={len(selected)}")
    else:
        for crate in selected:
            print(crate)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
