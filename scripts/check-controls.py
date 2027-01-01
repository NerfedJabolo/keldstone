#!/usr/bin/env python3
"""Mechanical guards for the recurring-bug structural controls.

The repository already has Clippy guards for UTF-8 string truncation and
direct reqwest client construction. This script adds the source-level ratchets
that Clippy cannot express:

* Host-header reads are confined to the shared authority helper and the HTTP
  parser/cache fallback sites. New gates must consume the effective authority
  instead of re-reading Host.
* Raw SystemTime::now production sites are counted per file. This is a
  ratchet: existing infrastructure sites are allowed, while any new raw time
  acquisition fails until it is migrated to an injectable Clock or explicitly
  reviewed in the baseline.

Test modules and integration-test files are excluded.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TEST_MARKER = re.compile(
    r"(?m)^\s*(?:#\[cfg\([^\n]*\btest\b[^\n]*\)\]|mod tests\s*\{)"
)
HOST_READ = re.compile(
    r"headers\s*\.\s*get\s*\(\s*(?:header::HOST|\"host\")\s*\)"
    r"|get\s*\(\s*header::HOST\s*\)"
    r"|name_eq_ignore_ascii_case\s*\(\s*\"host\"\s*\)"
    r"|eq_ignore_ascii_case\s*\(\s*b\"host\"\s*\)"
)
SYSTEM_TIME_NOW = re.compile(r"SystemTime::now\s*\(")

# (file, allowed production occurrences) -- the ratchet for Host reads.
HOST_READ_BASELINE = {
    "crates/keldstone/src/cache.rs": 1,
    "crates/keldstone/src/host.rs": 1,
    "crates/keldstone-http/src/parser.rs": 1,
}

# (file, allowed production occurrences) -- the current SystemTime debt.
# Lowering a value is always allowed; increasing one requires migrating the
# call to an injectable Clock or adding a reviewed baseline entry.
SYSTEM_TIME_BASELINE = {
    "crates/keldstone-http-client/src/lib.rs": 1,
    "crates/keldstone-notify/src/webhook.rs": 1,
    "crates/keldstone/src/static_files.rs": 1,
    "crates/keldstone-lease/src/redis.rs": 1,
    "crates/keldstone-panel/src/runtime.rs": 1,
    "crates/keldstone-clock/src/lib.rs": 1,
    "crates/keldstone-pubsub/src/presence.rs": 2,
    "crates/keldstone-pubsub/src/presence_redis.rs": 1,
    "crates/keldstone-pubsub/src/presence_postgres.rs": 1,
    "crates/keldstone-testkit/src/lib.rs": 1,
    "crates/keldstone-cli/src/generate.rs": 1,
    "crates/keldstone-cli/src/main.rs": 2,
    "crates/keldstone-mail/src/activity.rs": 1,
    "crates/keldstone-http/src/http3.rs": 1,
    "crates/keldstone-http/src/http2.rs": 2,
    "crates/keldstone-http/src/conn.rs": 3,
    "crates/keldstone-redis/src/lib.rs": 4,
    "crates/keldstone-cache/src/redis_store.rs": 1,
    "crates/keldstone-audit/src/lib.rs": 1,
}


def production_prefix(text: str) -> str:
    """Return the source before the first inline test module/marker."""
    marker = TEST_MARKER.search(text)
    return text[: marker.start()] if marker else text


def counts(pattern: re.Pattern[str]) -> dict[str, int]:
    result: dict[str, int] = {}
    for path in sorted((ROOT / "crates").glob("*/src/**/*.rs")):
        text = production_prefix(path.read_text(encoding="utf-8"))
        count = len(pattern.findall(text))
        if count:
            result[str(path.relative_to(ROOT))] = count
    return result


def check_ratchet(
    label: str,
    found: dict[str, int],
    baseline: dict[str, int],
    *,
    fail_unlisted: bool = True,
) -> list[str]:
    failures: list[str] = []
    for file, count in sorted(found.items()):
        allowed = baseline.get(file)
        if allowed is None and fail_unlisted:
            failures.append(f"{label}: new site in {file} ({count} occurrence(s))")
        elif allowed is not None and count > allowed:
            failures.append(
                f"{label}: {file} has {count} occurrence(s), baseline is {allowed}"
            )
    return failures


def main() -> int:
    failures: list[str] = []
    failures.extend(
        check_ratchet(
            "Host-header read",
            counts(HOST_READ),
            HOST_READ_BASELINE,
        )
    )
    failures.extend(
        check_ratchet(
            "SystemTime::now",
            counts(SYSTEM_TIME_NOW),
            SYSTEM_TIME_BASELINE,
        )
    )
    if failures:
        print("structural control checks failed:", file=sys.stderr)
        for failure in failures:
            print(f"  - {failure}", file=sys.stderr)
        print(
            "Use keldstone::host for host decisions and injectable Clock APIs for "
            "time; update the reviewed baseline only with an intentional migration.",
            file=sys.stderr,
        )
        return 1
    print("structural control checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
