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
manifest.write_text(text)
PY
    (
        cd "$tmp/$name"
        CARGO_TARGET_DIR="$root/target" cargo check --quiet
        routes=$(CARGO_TARGET_DIR="$root/target" "$cli" routes)
        echo "$routes" | grep -q "METHOD"
        CARGO_TARGET_DIR="$root/target" "$cli" openapi
        grep -q '"openapi": "3.1.0"' openapi.json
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
