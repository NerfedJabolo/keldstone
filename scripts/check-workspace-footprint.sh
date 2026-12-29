#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

clean=0
if [[ "${1:-}" == "--clean" ]]; then
    clean=1
elif [[ $# -gt 0 ]]; then
    echo "usage: $0 [--clean]" >&2
    exit 2
fi

echo "Workspace footprint (${ROOT}):"
for path in target node_modules packages/client/dist packages/node/dist benchmarks/results/raw benchmarks/node/.native benchmarks/node/node_modules; do
    if [[ -e "$path" ]]; then
        du -sh "$path"
    fi
done

echo
df -h "$ROOT" | awk 'NR==1 || NR==2'

if [[ "$clean" -eq 1 ]]; then
    echo
    echo "Cleaning known build and temporary artifacts..."
    rm -rf target packages/client/dist packages/node/dist benchmarks/results/raw \
        benchmarks/node/.native benchmarks/node/node_modules \
        packages/node-native/keldstone_node_native.node
    find "$ROOT" -maxdepth 4 -type d -name 'keldstone-wave-*' -prune -exec rm -rf {} +
    echo "Cleanup complete."
    echo
    echo "Workspace footprint after cleanup:"
    df -h "$ROOT" | awk 'NR==1 || NR==2'
fi

echo
echo "Ignored artifacts:"
git status --ignored --short | sed -n '1,80p'
