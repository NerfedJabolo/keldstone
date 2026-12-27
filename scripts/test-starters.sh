#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)

cargo build --manifest-path "$root/Cargo.toml" -p rustify-cli
cli="$root/target/debug/rustify"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

for template in api web full; do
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
    'rustify = { version = "1.0.0", features = ["batteries"] }',
    f'rustify = {{ path = "{root / "crates/rustify"}", features = ["batteries"] }}',
)
text = text.replace(
    'rustify-sqlx = { version = "1.0.0", features = ["sqlite"] }',
    f'rustify-sqlx = {{ path = "{root / "crates/rustify-sqlx"}", features = ["sqlite"] }}',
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
manifest.write_text(text)
PY
    (
        cd "$tmp/$name"
        CARGO_TARGET_DIR="$root/target" cargo check --quiet
        routes=$(CARGO_TARGET_DIR="$root/target" "$cli" routes)
        echo "$routes" | grep -q "METHOD"
        CARGO_TARGET_DIR="$root/target" "$cli" openapi
        grep -q '"openapi": "3.1.0"' openapi.json
        CARGO_TARGET_DIR="$root/target" cargo run --quiet --bin export -- --manifest-v5 >/dev/null
    )
done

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
)

echo "starter and CLI smoke checks passed"
