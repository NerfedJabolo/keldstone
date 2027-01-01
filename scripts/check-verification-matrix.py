#!/usr/bin/env python3
"""Fail CI when a test named in docs/verification-matrix.md disappears."""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MATRIX = ROOT / "docs" / "verification-matrix.md"
CODE_SUFFIXES = {".rs", ".mjs", ".js", ".ts", ".py", ".sh"}
TEST_DIRS = [ROOT / "crates", ROOT / "packages", ROOT / "scripts", ROOT / "tutorials"]
CODE_SPAN = re.compile(r"`([^`]+)`")


def code_text() -> str:
    parts: list[str] = []
    for directory in TEST_DIRS:
        for path in directory.rglob("*"):
            if path.is_file() and path.suffix in CODE_SUFFIXES:
                try:
                    parts.append(path.read_text(encoding="utf-8"))
                except (OSError, UnicodeDecodeError):
                    continue
    return "\n".join(parts)


def matrix_evidence() -> list[tuple[str, list[str]]]:
    rows: list[tuple[str, list[str]]] = []
    for line in MATRIX.read_text(encoding="utf-8").splitlines():
        if not line.startswith("|"):
            continue
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if len(cells) < 3 or cells[0] in {"Guarantee", ""} or set(cells[0]) <= {"-", ":"}:
            continue
        names = [name for name in CODE_SPAN.findall(cells[1]) if " " not in name]
        rows.append((cells[0], names))
    return rows


def main() -> int:
    if not MATRIX.is_file():
        print(f"missing verification matrix: {MATRIX}", file=sys.stderr)
        return 1
    source = code_text()
    rows = matrix_evidence()
    failures: list[str] = []
    checked = 0
    for claim, names in rows:
        if not names:
            failures.append(f"row has no named test evidence: {claim}")
            continue
        for name in names:
            checked += 1
            if name not in source:
                failures.append(f"{claim}: missing test `{name}`")
    if failures:
        print("verification matrix check failed:", file=sys.stderr)
        for failure in failures:
            print(f"  - {failure}", file=sys.stderr)
        return 1
    print(f"verification matrix passed ({len(rows)} claims, {checked} test references)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
