"""Small read-only helpers for the crates.io sparse index.

The release tooling must not treat a crate as published merely because a
Cargo.toml says so. The sparse index is the canonical view Cargo itself uses
to resolve versions, so it is also the right source for deciding whether a
SemVer baseline exists or whether a version was already uploaded.
"""

from __future__ import annotations

import json
import time
import urllib.error
import urllib.request
from typing import Any

INDEX_BASE = "https://index.crates.io"
USER_AGENT = "keldstone-release-tooling (https://github.com/NerfedJabolo/keldstone)"
_RETRYABLE_HTTP = {429, 500, 502, 503, 504}


class RegistryError(RuntimeError):
    """The crates.io index could not be read reliably."""


def index_path(name: str) -> str:
    """Return the sparse-index path for a crate name."""
    normalized = name.lower()
    if not normalized:
        raise ValueError("crate name cannot be empty")
    if len(normalized) == 1:
        return f"1/{normalized}"
    if len(normalized) == 2:
        return f"2/{normalized}"
    if len(normalized) == 3:
        return f"3/{normalized[0]}/{normalized}"
    return f"{normalized[:2]}/{normalized[2:4]}/{normalized}"


def _get_index_body(name: str, *, timeout: float, retries: int) -> str | None:
    url = f"{INDEX_BASE}/{index_path(name)}"
    last_error = ""
    for attempt in range(1, retries + 1):
        request = urllib.request.Request(
            url,
            headers={
                "User-Agent": USER_AGENT,
                "Accept": "application/json",
            },
        )
        try:
            with urllib.request.urlopen(request, timeout=timeout) as response:
                return response.read().decode("utf-8")
        except urllib.error.HTTPError as exc:
            if exc.code == 404:
                return None
            if exc.code not in _RETRYABLE_HTTP or attempt == retries:
                raise RegistryError(
                    f"crates.io index request failed with HTTP {exc.code} for {url}"
                ) from exc
            last_error = f"HTTP {exc.code}"
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            if attempt == retries:
                raise RegistryError(
                    f"crates.io index request failed for {url}: {exc}"
                ) from exc
            last_error = str(exc)
        time.sleep(min(2 ** (attempt - 1), 10))

    raise RegistryError(f"crates.io index request failed for {url}: {last_error}")


def fetch_versions(
    name: str,
    *,
    timeout: float = 20.0,
    retries: int = 3,
) -> list[dict[str, Any]] | None:
    """Return sparse-index entries for *name*, or ``None`` when unpublished."""
    body = _get_index_body(name, timeout=timeout, retries=retries)
    if body is None:
        return None

    entries: list[dict[str, Any]] = []
    for line in body.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            entry = json.loads(line)
        except json.JSONDecodeError as exc:
            raise RegistryError(
                f"crates.io index returned invalid JSON for {name}: {exc}"
            ) from exc
        if isinstance(entry, dict):
            entries.append(entry)
    return entries


def crate_exists(name: str, **kwargs: Any) -> bool:
    return fetch_versions(name, **kwargs) is not None


def version_exists(name: str, version: str, **kwargs: Any) -> bool:
    entries = fetch_versions(name, **kwargs)
    if entries is None:
        return False
    return any(str(entry.get("vers")) == version for entry in entries)


def has_published_baseline(name: str, **kwargs: Any) -> bool:
    """Whether a crate has a non-yanked, non-prerelease release to compare to."""
    entries = fetch_versions(name, **kwargs)
    if entries is None:
        return False
    for entry in entries:
        version = str(entry.get("vers", ""))
        if entry.get("yanked", False):
            continue
        if "-" in version:
            continue
        return True
    return False


def wait_for_version(
    name: str,
    version: str,
    *,
    timeout: float,
    interval: float = 5.0,
    timeout_per_request: float = 20.0,
    retries: int = 3,
) -> None:
    """Block until *version* is visible in the crates.io sparse index."""
    deadline = time.monotonic() + timeout
    while True:
        if version_exists(
            name,
            version,
            timeout=timeout_per_request,
            retries=retries,
        ):
            return
        if time.monotonic() >= deadline:
            raise RegistryError(
                f"timed out after {timeout:.0f}s waiting for "
                f"{name} {version} to appear in the crates.io index"
            )
        time.sleep(interval)
