#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)

cargo build --manifest-path "$root/Cargo.toml" -p rustify-framework-cli
cli="$root/target/debug/rustify"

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
    'rustify = { package = "rustify-framework", version = "1.0.0", features = ["batteries"] }',
    f'rustify = {{ package = "rustify-framework", path = "{root / "crates/rustify"}", features = ["batteries"] }}',
)
text = text.replace(
    'rustify-sqlx = { version = "1.0.0", features = ["sqlite"] }',
    f'rustify-sqlx = {{ path = "{root / "crates/rustify-sqlx"}", features = ["sqlite"] }}',
)
text = text.replace(
    'rustify-sqlx = { version = "1.0.0", features = ["sqlite", "migrate"] }',
    f'rustify-sqlx = {{ path = "{root / "crates/rustify-sqlx"}", features = ["sqlite", "migrate"] }}',
)
text = text.replace(
    'rustify-templates = { version = "1.0.0", features = ["askama"] }',
    f'rustify-templates = {{ path = "{root / "crates/rustify-templates"}", features = ["askama"] }}',
)
text = text.replace(
    'rustify-jobs = { version = "1.0.0", features = ["sqlite"] }',
    f'rustify-jobs = {{ path = "{root / "crates/rustify-jobs"}", features = ["sqlite"] }}',
)
text = text.replace(
    'rustify-mail = { version = "1.0.0", features = ["jobs"] }',
    f'rustify-mail = {{ path = "{root / "crates/rustify-mail"}", features = ["jobs"] }}',
)
text = text.replace(
    'rustify-auth-session = { version = "1.0.0" }',
    f'rustify-auth-session = {{ path = "{root / "crates/rustify-auth-session"}" }}',
)
text = text.replace(
    'rustify-auth-sqlx = { version = "1.0.0", features = ["sqlite"] }',
    f'rustify-auth-sqlx = {{ path = "{root / "crates/rustify-auth-sqlx"}", features = ["sqlite"] }}',
)
text = text.replace(
    'rustify-config = "1.0.0"',
    f'rustify-config = {{ path = "{root / "crates/rustify-config"}" }}',
)
text = text.replace(
    'rustify-panel = "1.0.0"',
    f'rustify-panel = {{ path = "{root / "crates/rustify-panel"}" }}',
)
text = text.replace(
    'rustify-auth-ui = "1.0.0"',
    f'rustify-auth-ui = {{ path = "{root / "crates/rustify-auth-ui"}" }}',
)
text = text.replace(
    'rustify-stack = { version = "1.0.0", features = ["jobs", "mail", "storage", "sqlx", "panel"] }',
    f'rustify-stack = {{ path = "{root / "crates/rustify-stack"}", features = ["jobs", "mail", "storage", "sqlx", "panel"] }}',
)
text = text.replace(
    'rustify-stack = { version = "1.0.0", features = [] }',
    f'rustify-stack = {{ path = "{root / "crates/rustify-stack"}", features = [] }}',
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
    'rustify = { package = "rustify-framework", version = "1.0.0", features = ["batteries"] }',
    f'rustify = {{ package = "rustify-framework", path = "{root / "crates/rustify"}", features = ["batteries"] }}',
)
text = text.replace(
    'rustify-panel = "1.0.0"',
    f'rustify-panel = {{ path = "{root / "crates/rustify-panel"}" }}',
)
text = text.replace(
    'rustify-auth-ui = "1.0.0"',
    f'rustify-auth-ui = {{ path = "{root / "crates/rustify-auth-ui"}" }}',
)
manifest.write_text(text)
PY
(
    cd "$tmp/starter-panel"
    CARGO_TARGET_DIR="$root/target" cargo check --quiet
    catalog=$(CARGO_TARGET_DIR="$root/target" cargo run --quiet --bin export -- --catalog)
    echo "$catalog" | grep -q '"/hello/{name}"'
    if echo "$catalog" | grep -q '/_rustify'; then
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
    "rustify-core", "rustify-http", "rustify-framework-derive", "rustify-framework",
    "rustify-framework-cli",
    "rustify-auth-password", "rustify-auth-api-key", "rustify-authz-casbin",
    "rustify-auth-jwt", "rustify-redis", "rustify-sqlx", "rustify-seaorm",
    "rustify-templates", "rustify-acme", "rustify-jobs", "rustify-mail",
    "rustify-notify", "rustify-auth-session", "rustify-auth-sqlx",
    "rustify-auth-oauth", "rustify-auth-passkey", "rustify-pubsub",
    "rustify-storage", "rustify-config", "rustify-panel", "rustify-stack",
    "rustify-testkit", "rustify-auth-ui", "rustify-webhook", "rustify-telemetry",
    "rustify-tenancy", "rustify-flags", "rustify-audit", "rustify-http-client",
]
paths = {
    "rustify-framework": "rustify",
    "rustify-framework-derive": "rustify-derive",
    "rustify-framework-cli": "rustify-cli",
}
for project in ["starter-lifecycle", "starter-sqlx-fullstack"]:
    manifest = base / project / "Cargo.toml"
    text = manifest.read_text()
    text = text.replace(
        'rustify = { package = "rustify-framework", version = "1.0.0", features = ["batteries"] }',
        f'rustify = {{ package = "rustify-framework", path = "{root / "crates/rustify"}", features = ["batteries"] }}',
    )
    for crate in crates:
        text = re.sub(
            rf'{re.escape(crate)} = \{{ version = "1\.0\.0"(?P<rest>[^}}]*) \}}',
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
    CARGO_TARGET_DIR="$root/target" RUSTIFY_CLIENT_GEN="$tmp/fake-client-gen" \
        "$cli" client client.ts
    test -s client.ts
    CARGO_TARGET_DIR="$root/target" RUSTIFY_CLIENT_GEN="$tmp/fake-client-gen" \
        "$cli" client --check client.ts
    printf '// stale\n' >> client.ts
    if CARGO_TARGET_DIR="$root/target" RUSTIFY_CLIENT_GEN="$tmp/fake-client-gen" \
        "$cli" client --check client.ts >/dev/null 2>&1; then
        echo "expected stale client check to fail" >&2
        exit 1
    fi
)

echo "starter and CLI smoke checks passed"
