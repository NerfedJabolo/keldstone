#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)

usage() {
    cat <<'EOF'
Usage: scripts/test-starters.sh [--debug|--release]

Builds generated starter templates and runs the CLI smoke checks.
The default debug mode is the fast PR gate. --release builds the CLI and the
same template/battery matrix in release mode, then verifies release-only
behavior (the developer panel is mounted only in debug builds, and the full
starter requires KELDSTONE_SESSION_KEY in release builds).

Covered matrix:
  - all templates (api, web, full, stack, fullstack) with default batteries
  - api with the panel battery
  - stack with lifecycle
  - fullstack with sqlx + lifecycle
EOF
}

mode=debug
while (($# > 0)); do
    case "$1" in
        --debug)
            mode=debug
            ;;
        --release)
            mode=release
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "test-starters: unknown argument: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

# Bash 3.2 (the default on macOS) treats an empty array expansion as unbound
# under `set -u`; the `${cargo_flags[@]+...}` form at each call site is safe
# on both older and newer Bash.
cargo_flags=()
if [[ "$mode" == "release" ]]; then
    cargo_flags+=(--release)
    # Release builds of the full starter require a session key. Use a
    # disposable smoke-test value here; the dedicated release check below
    # verifies that the same build fails when the key is absent.
    export KELDSTONE_SESSION_KEY="keldstone-release-smoke-session-key-0123456789abcdefghijklmnopqrstuvwxyz"
fi

cargo build ${cargo_flags[@]+"${cargo_flags[@]}"} --manifest-path "$root/Cargo.toml" -p keldstone-cli
cli="$root/target/$mode/keldstone"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

for template in api web full stack fullstack; do
    name="starter-$template"
    (
        cd "$tmp"
        "$cli" new "$name" --template "$template"
    )
    python3 - "$tmp/$name/Cargo.toml" "$root" <<'PY'
from pathlib import Path
import sys

manifest = Path(sys.argv[1])
root = Path(sys.argv[2])
text = manifest.read_text()
text = text.replace(
    'keldstone = { version = "1.5.2", features = ["batteries"] }',
    f'keldstone = {{ path = "{root / "crates/keldstone"}", features = ["batteries"] }}',
)
text = text.replace(
    'keldstone-sqlx = { version = "1.5.2", features = ["sqlite"] }',
    f'keldstone-sqlx = {{ path = "{root / "crates/keldstone-sqlx"}", features = ["sqlite"] }}',
)
text = text.replace(
    'keldstone-sqlx = { version = "1.5.2", features = ["sqlite", "migrate"] }',
    f'keldstone-sqlx = {{ path = "{root / "crates/keldstone-sqlx"}", features = ["sqlite", "migrate"] }}',
)
text = text.replace(
    'keldstone-templates = { version = "1.5.2", features = ["askama"] }',
    f'keldstone-templates = {{ path = "{root / "crates/keldstone-templates"}", features = ["askama"] }}',
)
text = text.replace(
    'keldstone-jobs = { version = "1.5.2", features = ["sqlite"] }',
    f'keldstone-jobs = {{ path = "{root / "crates/keldstone-jobs"}", features = ["sqlite"] }}',
)
text = text.replace(
    'keldstone-mail = { version = "1.5.2", features = ["jobs"] }',
    f'keldstone-mail = {{ path = "{root / "crates/keldstone-mail"}", features = ["jobs"] }}',
)
text = text.replace(
    'keldstone-auth-session = { version = "1.5.2" }',
    f'keldstone-auth-session = {{ path = "{root / "crates/keldstone-auth-session"}" }}',
)
text = text.replace(
    'keldstone-auth-sqlx = { version = "1.5.2", features = ["sqlite"] }',
    f'keldstone-auth-sqlx = {{ path = "{root / "crates/keldstone-auth-sqlx"}", features = ["sqlite"] }}',
)
text = text.replace(
    'keldstone-config = "1.5.2"',
    f'keldstone-config = {{ path = "{root / "crates/keldstone-config"}" }}',
)
text = text.replace(
    'keldstone-panel = "1.5.2"',
    f'keldstone-panel = {{ path = "{root / "crates/keldstone-panel"}" }}',
)
text = text.replace(
    'keldstone-auth-ui = "1.5.2"',
    f'keldstone-auth-ui = {{ path = "{root / "crates/keldstone-auth-ui"}" }}',
)
text = text.replace(
    'keldstone-stack = { version = "1.5.2", features = ["jobs", "mail", "storage", "sqlx", "panel"] }',
    f'keldstone-stack = {{ path = "{root / "crates/keldstone-stack"}", features = ["jobs", "mail", "storage", "sqlx", "panel"] }}',
)
text = text.replace(
    'keldstone-stack = { version = "1.5.2", features = [] }',
    f'keldstone-stack = {{ path = "{root / "crates/keldstone-stack"}", features = [] }}',
)
manifest.write_text(text)
PY
    (
        cd "$tmp/$name"
        CARGO_TARGET_DIR="$root/target" cargo check --quiet ${cargo_flags[@]+"${cargo_flags[@]}"}
        routes=$(CARGO_TARGET_DIR="$root/target" "$cli" routes)
        echo "$routes" | grep -q "METHOD"
        routes=$(CARGO_TARGET_DIR="$root/target" "$cli" routes --catalog)
        echo "$routes" | grep -q "KIND"
        CARGO_TARGET_DIR="$root/target" "$cli" openapi
        grep -q '"openapi": "3.1.0"' openapi.json
        CARGO_TARGET_DIR="$root/target" cargo run --quiet ${cargo_flags[@]+"${cargo_flags[@]}"} --bin export -- --manifest-v5 >/dev/null
        CARGO_TARGET_DIR="$root/target" cargo run --quiet ${cargo_flags[@]+"${cargo_flags[@]}"} --bin export -- --catalog >/dev/null
    )
done

(
    cd "$tmp"
    "$cli" new starter-panel --template api --with-panel
)
python3 - "$tmp/starter-panel/Cargo.toml" "$root" <<'PY'
from pathlib import Path
import sys

manifest = Path(sys.argv[1])
root = Path(sys.argv[2])
text = manifest.read_text()
text = text.replace(
    'keldstone = { version = "1.5.2", features = ["batteries"] }',
    f'keldstone = {{ path = "{root / "crates/keldstone"}", features = ["batteries"] }}',
)
text = text.replace(
    'keldstone-panel = "1.5.2"',
    f'keldstone-panel = {{ path = "{root / "crates/keldstone-panel"}" }}',
)
text = text.replace(
    'keldstone-auth-ui = "1.5.2"',
    f'keldstone-auth-ui = {{ path = "{root / "crates/keldstone-auth-ui"}" }}',
)
manifest.write_text(text)
PY
(
    cd "$tmp/starter-panel"
    CARGO_TARGET_DIR="$root/target" cargo check --quiet ${cargo_flags[@]+"${cargo_flags[@]}"}
    catalog=$(CARGO_TARGET_DIR="$root/target" cargo run --quiet ${cargo_flags[@]+"${cargo_flags[@]}"} --bin export -- --catalog)
    echo "$catalog" | grep -q '"/hello/{name}"'
    if echo "$catalog" | grep -q '/_keldstone'; then
        echo "panel routes leaked into the starter exporter catalog" >&2
        exit 1
    fi
)

(
    cd "$tmp"
    "$cli" new starter-lifecycle --template stack --with lifecycle
    "$cli" new starter-sqlx-fullstack --template fullstack --with sqlx,lifecycle
)
python3 - "$tmp" "$root" <<'PY'
from pathlib import Path
import re
import sys

base = Path(sys.argv[1])
root = Path(sys.argv[2])
crates = [
    "keldstone-core", "keldstone-http", "keldstone-derive", "keldstone",
    "keldstone-cli",
    "keldstone-auth-password", "keldstone-auth-api-key", "keldstone-authz-casbin",
    "keldstone-auth-jwt", "keldstone-redis", "keldstone-sqlx", "keldstone-seaorm",
    "keldstone-templates", "keldstone-acme", "keldstone-jobs", "keldstone-mail",
    "keldstone-notify", "keldstone-auth-session", "keldstone-auth-sqlx",
    "keldstone-auth-oauth", "keldstone-auth-passkey", "keldstone-pubsub",
    "keldstone-storage", "keldstone-config", "keldstone-panel", "keldstone-stack",
    "keldstone-testkit", "keldstone-auth-ui", "keldstone-webhook", "keldstone-telemetry",
    "keldstone-tenancy", "keldstone-flags", "keldstone-audit", "keldstone-http-client",
]
paths = {
    "keldstone": "keldstone",
    "keldstone-derive": "keldstone-derive",
    "keldstone-cli": "keldstone-cli",
}
for project in ["starter-lifecycle", "starter-sqlx-fullstack"]:
    manifest = base / project / "Cargo.toml"
    text = manifest.read_text()
    text = text.replace(
        'keldstone = { version = "1.5.2", features = ["batteries"] }',
        f'keldstone = {{ path = "{root / "crates/keldstone"}", features = ["batteries"] }}',
    )
    for crate in crates:
        text = re.sub(
            rf'{re.escape(crate)} = \{{ version = "1\.5\.2"(?P<rest>[^}}]*) \}}',
            lambda match, crate=crate: (
                f'{crate} = {{ path = "{root / "crates" / paths.get(crate, crate)}"{match.group("rest")} }}'
            ),
            text,
        )
    manifest.write_text(text)
PY
for project in starter-lifecycle starter-sqlx-fullstack; do
    (
        cd "$tmp/$project"
        CARGO_TARGET_DIR="$root/target" cargo check --quiet ${cargo_flags[@]+"${cargo_flags[@]}"}
    )
done
(
    cd "$tmp/starter-sqlx-fullstack"
    CARGO_TARGET_DIR="$root/target" cargo run --quiet ${cargo_flags[@]+"${cargo_flags[@]}"} --bin db -- status --json \
        | grep -q '"verified"'
)

(
    cd "$tmp/starter-api"
    cat > "$tmp/fake-client-gen" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf '// fake generated client\n' > "$2"
EOF
    chmod +x "$tmp/fake-client-gen"
    CARGO_TARGET_DIR="$root/target" KELDSTONE_CLIENT_GEN="$tmp/fake-client-gen" \
        "$cli" client client.ts
    test -s client.ts
    CARGO_TARGET_DIR="$root/target" KELDSTONE_CLIENT_GEN="$tmp/fake-client-gen" \
        "$cli" client --check client.ts
    printf '// stale\n' >> client.ts
    if CARGO_TARGET_DIR="$root/target" KELDSTONE_CLIENT_GEN="$tmp/fake-client-gen" \
        "$cli" client --check client.ts >/dev/null 2>&1; then
        echo "expected stale client check to fail" >&2
        exit 1
    fi
)

if [[ "$mode" == "release" ]]; then
    (
        cd "$tmp/starter-stack"
        CARGO_TARGET_DIR="$root/target" cargo build --quiet ${cargo_flags[@]+"${cargo_flags[@]}"} --bin starter-stack
    )
    (
        cd "$tmp/starter-panel"
        CARGO_TARGET_DIR="$root/target" cargo build --quiet ${cargo_flags[@]+"${cargo_flags[@]}"} --bin starter-panel
    )
    (
        cd "$tmp/starter-api"
        CARGO_TARGET_DIR="$root/target" cargo build --quiet ${cargo_flags[@]+"${cargo_flags[@]}"} --bin starter-api
    )
    (
        cd "$tmp/starter-web"
        CARGO_TARGET_DIR="$root/target" cargo build --quiet ${cargo_flags[@]+"${cargo_flags[@]}"} --bin starter-web
    )
    (
        cd "$tmp/starter-fullstack"
        CARGO_TARGET_DIR="$root/target" cargo build --quiet ${cargo_flags[@]+"${cargo_flags[@]}"} --bin starter-fullstack
    )
    (
        cd "$tmp/starter-full"
        CARGO_TARGET_DIR="$root/target" cargo build --quiet ${cargo_flags[@]+"${cargo_flags[@]}"} --bin starter-full
    )
    # Keep the debug-only panel wiring in the generated sources; the release
    # binaries below prove that the guarded branch is compiled out.
    grep -qF '#[cfg(debug_assertions)]' "$tmp/starter-stack/src/main.rs"
    grep -qF 'mount_panel' "$tmp/starter-stack/src/main.rs"
    grep -qF '#[cfg(debug_assertions)]' "$tmp/starter-panel/src/main.rs"
    grep -qF 'keldstone_panel::Panel::new()' "$tmp/starter-panel/src/main.rs"
    python3 - "$root/target/release" "$tmp" <<'PY'
from pathlib import Path
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request

target = Path(sys.argv[1])
tmp = Path(sys.argv[2])


def wait_for_url(process, log_path):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        text = log_path.read_text() if log_path.exists() else ""
        for line in text.splitlines():
            if line.startswith("listening on http://"):
                return line[len("listening on ") :].strip()
        if process.poll() is not None:
            raise SystemExit(f"server exited before listening:\n{text}")
        time.sleep(0.1)
    raise SystemExit(f"server did not start:\n{log_path.read_text()}")


def request_status(url):
    try:
        with urllib.request.urlopen(url, timeout=10) as response:
            return response.status
    except urllib.error.HTTPError as error:
        return error.code


def check_release_server(binary, route, label):
    log = tmp / f"{label}.log"
    cwd = tmp / label
    if not cwd.is_dir():
        cwd = tmp
    with log.open("w") as output:
        environment = dict(os.environ, KELDSTONE_ADDR="127.0.0.1:0")
        process = subprocess.Popen(
            [str(binary)],
            cwd=cwd,
            stdout=output,
            stderr=subprocess.STDOUT,
            env=environment,
        )
        try:
            url = wait_for_url(process, log)
            status = request_status(url + route)
            assert status == 200, f"{label}: {route} returned {status}"
            panel_status = request_status(url + "/_keldstone/")
            assert panel_status == 404, (
                f"{label}: release build exposed the developer panel "
                f"(GET /_keldstone/ -> {panel_status})"
            )
            text = log.read_text()
            assert "developer panel:" not in text, (
                f"{label}: release build printed a developer panel URL:\n{text}"
            )
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    print(f"release developer panel check passed for {label}")


check_release_server(target / "starter-stack", "/", "starter-stack")
check_release_server(target / "starter-panel", "/hello/world", "starter-panel")
check_release_server(target / "starter-api", "/hello/world", "starter-api")
check_release_server(target / "starter-web", "/api/status", "starter-web")
check_release_server(target / "starter-fullstack", "/api/status", "starter-fullstack")
check_release_server(target / "starter-full", "/", "starter-full")

# The full starter has a development session key only in debug builds.
full = target / "starter-full"
environment = {
    key: value for key, value in os.environ.items() if key != "KELDSTONE_SESSION_KEY"
}
environment["KELDSTONE_ADDR"] = "127.0.0.1:0"
result = subprocess.run(
    [str(full)],
    cwd=tmp,
    env=environment,
    capture_output=True,
    text=True,
    timeout=60,
)
combined = result.stdout + result.stderr
assert result.returncode != 0, (
    f"starter-full started without KELDSTONE_SESSION_KEY:\n{combined}"
)
assert "KELDSTONE_SESSION_KEY must be set in release builds" in combined, combined
print("release session-key check passed for starter-full")
PY
fi

echo "starter and CLI smoke checks passed (${mode})"
