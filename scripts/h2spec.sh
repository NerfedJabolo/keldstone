#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

version="v2.6.0"
archive="h2spec_linux_amd64.tar.gz"
url="https://github.com/summerwind/h2spec/releases/download/${version}/${archive}"
sha256="157ee0de702e01ad40e752dbf074b366027e550c8e7504f9450da2809e279318"

vendor="${H2SPEC_VENDOR_DIR:-target/h2spec}"
bin="${vendor}/h2spec"
if [[ ! -x "$bin" ]]; then
  mkdir -p "$vendor"
  tmp="$(mktemp -d)"
  curl -fsSL --retry 3 --retry-delay 1 "$url" -o "${tmp}/${archive}"
  echo "${sha256}  ${tmp}/${archive}" | sha256sum -c -
  tar -xzf "${tmp}/${archive}" -C "$vendor" h2spec
  rm -rf "$tmp"
fi

port="${H2SPEC_PORT:-0}"
log="${TMPDIR:-/tmp}/keldstone-h2spec-server-$$.log"
cargo build --quiet -p keldstone-http --example h2c_conformance --features http2
binary="${CARGO_TARGET_DIR:-target}/debug/examples/h2c_conformance"
H2SPEC_PORT="$port" "$binary" >"$log" 2>&1 &
server_pid=$!

cleanup() {
  kill "$server_pid" 2>/dev/null || true
  wait "$server_pid" 2>/dev/null || true
  rm -f "$log"
}
trap cleanup EXIT

for _ in $(seq 1 200); do
  if grep -q "listening on" "$log"; then
    break
  fi
  if ! kill -0 "$server_pid" 2>/dev/null; then
    cat "$log" >&2
    exit 1
  fi
  sleep 0.1
done
if ! grep -q "listening on" "$log"; then
  cat "$log" >&2
  echo "h2spec conformance server did not start" >&2
  exit 1
fi
address="$(grep -m1 '^listening on ' "$log" | sed 's/^listening on //')"
port="${address##*:}"

"$bin" -S -h 127.0.0.1 -p "$port" -o 2
