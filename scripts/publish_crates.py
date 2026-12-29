#!/usr/bin/env python3
"""Publish Rustify's crates to crates.io in dependency order.

Without ``--execute`` this is a read-only plan: it prints the order and whether
each version already exists on crates.io, and never invokes ``cargo publish``.
The release workflow passes ``--execute`` after the tree has been verified and
the GitHub ``release`` environment has been approved.

The script is idempotent. A version that already exists in the crates.io index
is skipped, which lets a release run be resumed after a partial failure. After
each successful upload it waits for the version to appear in the sparse index
before publishing dependants because Cargo resolves the next crate against
crates.io, not against the local workspace.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import time
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from crates_io import (  # noqa: E402
    RegistryError,
    version_exists,
    wait_for_version,
)
from release_order import (  # noqa: E402
    ROOT,
    ReleaseOrderError,
    compute_order_from_metadata,
    load_metadata,
    publishable_package_map,
)


def log(message: str) -> None:
    print(f"publish_crates: {message}", flush=True)


INDEX_CHECK_KWARGS: dict[str, object] = {"timeout": 20.0, "retries": 3}


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Plan or publish publishable workspace crates to crates.io in "
            "dependency order. The default is a read-only plan."
        )
    )
    parser.add_argument(
        "--manifest-path",
        type=Path,
        default=ROOT / "Cargo.toml",
        help="path to the workspace Cargo.toml (default: %(default)s)",
    )
    parser.add_argument(
        "--execute",
        action="store_true",
        help="actually run `cargo publish` (requires a clean tree and registry credentials)",
    )
    parser.add_argument(
        "--wait-timeout",
        type=float,
        default=1800.0,
        help="seconds to wait for each version to reach the index (default: %(default)s)",
    )
    parser.add_argument(
        "--poll-interval",
        type=float,
        default=5.0,
        help="seconds between index checks while waiting (default: %(default)s)",
    )
    parser.add_argument(
        "--publish-attempts",
        type=int,
        default=3,
        help="attempts per crate when a publish fails (default: %(default)s)",
    )
    parser.add_argument(
        "--retry-delay",
        type=float,
        default=30.0,
        help="seconds between publish attempts (default: %(default)s)",
    )
    return parser.parse_args(argv)


def publish_one(
    crate: str,
    version: str,
    args: argparse.Namespace,
    manifest_path: Path,
) -> None:
    command = [
        "cargo",
        "publish",
        "-p",
        crate,
        "--locked",
        "--manifest-path",
        str(manifest_path),
    ]
    for attempt in range(1, args.publish_attempts + 1):
        log(f"publishing {crate} {version} (attempt {attempt}/{args.publish_attempts})")
        proc = subprocess.run(command, cwd=manifest_path.parent)
        if proc.returncode == 0:
            return
        # A failure can happen after the upload succeeds while Cargo waits for
        # registry state. Never retry a version that is already visible.
        if version_exists(crate, version, **INDEX_CHECK_KWARGS):
            log(f"{crate} {version} is already visible in the crates.io index")
            return
        if attempt == args.publish_attempts:
            raise ReleaseOrderError(
                f"cargo publish failed for {crate} {version} after "
                f"{args.publish_attempts} attempts (exit {proc.returncode})"
            )
        log(
            f"publish failed for {crate} {version}; waiting "
            f"{args.retry_delay:.0f}s for crates.io in case the failure was "
            "propagation-related"
        )
        time.sleep(args.retry_delay)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    manifest_path = args.manifest_path.resolve()

    try:
        metadata = load_metadata(manifest_path)
        order = compute_order_from_metadata(metadata)
        packages = publishable_package_map(metadata)
        if not order:
            log("no publishable crates found; nothing to do")
            return 0

        log(f"publish order ({len(order)} crates): {', '.join(order)}")
        for crate in order:
            version = packages[crate]["version"]
            exists = version_exists(crate, version, **INDEX_CHECK_KWARGS)
            if not args.execute:
                state = "would skip (already on crates.io)" if exists else "would publish"
                log(f"{state}: {crate} {version}")
                continue

            if exists:
                log(f"skipping {crate} {version}: already on crates.io")
                continue

            publish_one(crate, version, args, manifest_path)
            log(f"waiting for {crate} {version} to reach the crates.io index")
            wait_for_version(
                crate,
                version,
                timeout=args.wait_timeout,
                interval=args.poll_interval,
            )
            log(f"confirmed {crate} {version} in the crates.io index")
    except (ReleaseOrderError, RegistryError) as exc:
        print(f"publish_crates: error: {exc}", file=sys.stderr)
        return 1

    if not args.execute:
        log("read-only plan complete; pass --execute to publish")
    else:
        log("all publishable crate versions are available on crates.io")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
