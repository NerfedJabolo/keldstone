#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)

cargo build --manifest-path "$root/Cargo.toml" -p keldstone-cli
cli="$root/target/debug/keldstone"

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
    'keldstone = { version = "1.1.0", features = ["batteries"] }',
    f'keldstone = {{ path = "{root / "crates/keldstone"}", features = ["batteries"] }}',
)
text = text.replace(
    'keldstone-sqlx = { version = "1.1.0", features = ["sqlite"] }',
    f'keldstone-sqlx = {{ path = "{root / "crates/keldstone-sqlx"}", features = ["sqlite"] }}',
)
text = text.replace(
    'keldstone-sqlx = { version = "1.1.0", features = ["sqlite", "migrate"] }',
    f'keldstone-sqlx = {{ path = "{root / "crates/keldstone-sqlx"}", features = ["sqlite", "migrate"] }}',
)
text = text.replace(
    'keldstone-templates = { version = "1.1.0", features = ["askama"] }',
    f'keldstone-templates = {{ path = "{root / "crates/keldstone-templates"}", features = ["askama"] }}',
)
text = text.replace(
    'keldstone-jobs = { version = "1.1.0", features = ["sqlite"] }',
    f'keldstone-jobs = {{ path = "{root / "crates/keldstone-jobs"}", features = ["sqlite"] }}',
)
text = text.replace(
    'keldstone-mail = { version = "1.1.0", features = ["jobs"] }',
    f'keldstone-mail = {{ path = "{root / "crates/keldstone-mail"}", features = ["jobs"] }}',
)
text = text.replace(
    'keldstone-auth-session = { version = "1.1.0" }',
    f'keldstone-auth-session = {{ path = "{root / "crates/keldstone-auth-session"}" }}',
)
text = text.replace(
    'keldstone-auth-sqlx = { version = "1.1.0", features = ["sqlite"] }',
    f'keldstone-auth-sqlx = {{ path = "{root / "crates/keldstone-auth-sqlx"}", features = ["sqlite"] }}',
)
text = text.replace(
    'keldstone-config = "1.1.0"',
    f'keldstone-config = {{ path = "{root / "crates/keldstone-config"}" }}',
)
text = text.replace(
    'keldstone-panel = "1.1.0"',
    f'keldstone-panel = {{ path = "{root / "crates/keldstone-panel"}" }}',
)
text = text.replace(
    'keldstone-auth-ui = "1.1.0"',
    f'keldstone-auth-ui = {{ path = "{root / "crates/keldstone-auth-ui"}" }}',
)
text = text.replace(
    'keldstone-stack = { version = "1.1.0", features = ["jobs", "mail", "storage", "sqlx", "panel"] }',
    f'keldstone-stack = {{ path = "{root / "crates/keldstone-stack"}", features = ["jobs", "mail", "storage", "sqlx", "panel"] }}',
)
text = text.replace(
    'keldstone-stack = { version = "1.1.0", features = [] }',
    f'keldstone-stack = {{ path = "{root / "crates/keldstone-stack"}", features = [] }}',
)
manifest.write_text(text)
PY
    (
        cd "$tmp/$name"
        CARGO_TARGET_DIR="$root/target" cargo check --quiet
        routes=$(CARGO_TARGET_DIR="$root/target" "$cli" routes)
        echo "$routes" | grep -q "METHOD"
        routes=$(CARGO_TARGET_DIR="$root/target" "$cli" routes --catalog)
        echo "$routes" | grep -q "KIND"
        CARGO_TARGET_DIR="$root/target" "$cli" openapi
        grep -q '"openapi": "3.1.0"' openapi.json
        CARGO_TARGET_DIR="$root/target" cargo run --quiet --bin export -- --manifest-v5 >/dev/null
        CARGO_TARGET_DIR="$root/target" cargo run --quiet --bin export -- --catalog >/dev/null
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
    'keldstone = { version = "1.1.0", features = ["batteries"] }',
    f'keldstone = {{ path = "{root / "crates/keldstone"}", features = ["batteries"] }}',
)
text = text.replace(
    'keldstone-panel = "1.1.0"',
    f'keldstone-panel = {{ path = "{root / "crates/keldstone-panel"}" }}',
)
text = text.replace(
    'keldstone-auth-ui = "1.1.0"',
    f'keldstone-auth-ui = {{ path = "{root / "crates/keldstone-auth-ui"}" }}',
)
manifest.write_text(text)
PY
(
    cd "$tmp/starter-panel"
    CARGO_TARGET_DIR="$root/target" cargo check --quiet
    catalog=$(CARGO_TARGET_DIR="$root/target" cargo run --quiet --bin export -- --catalog)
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
        'keldstone = { version = "1.1.0", features = ["batteries"] }',
        f'keldstone = {{ path = "{root / "crates/keldstone"}", features = ["batteries"] }}',
    )
    for crate in crates:
        text = re.sub(
            rf'{re.escape(crate)} = \{{ version = "1\.1\.0"(?P<rest>[^}}]*) \}}',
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
        CARGO_TARGET_DIR="$root/target" cargo check --quiet
    )
done
(
    cd "$tmp/starter-sqlx-fullstack"
    CARGO_TARGET_DIR="$root/target" cargo run --quiet --bin db -- status --json \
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

echo "starter and CLI smoke checks passed"
