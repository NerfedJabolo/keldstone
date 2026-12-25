#!/usr/bin/env bash
# Build and run the reference HTTP/1.1 baselines with oha.
#
# Requirements:
#   - cargo/rustc (to build the hyper and Rustify engine baselines)
#   - pnpm and Node.js (to run the Fastify baseline; its dependency is local)
#   - oha 1.x on PATH, or set OHA=/path/to/oha
#   - systemd-run with a user manager and cgroup v2 when the optional CPU or
#     memory ceilings are set (SERVER_CPU_QUOTA, SERVER_MEMORY_MAX,
#     LOADGEN_CPU_QUOTA, LOADGEN_MEMORY_MAX)
#
# Raw oha JSON and logs go under benchmarks/results/raw/ (gitignored).
# The summary table is printed to stdout and saved next to the raw data.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OHA="${OHA:-oha}"
DURATION="${DURATION:-5s}"
CONNECTIONS="${CONNECTIONS:-64}"
TRIALS="${TRIALS:-3}"
REQUEST_TIMEOUT="${REQUEST_TIMEOUT:-30s}"
HYPER_ADDR="${HYPER_ADDR:-127.0.0.1:3001}"
FASTIFY_ADDR="${FASTIFY_ADDR:-127.0.0.1:3002}"
RUSTIFY_ADDR="${RUSTIFY_ADDR:-127.0.0.1:3003}"
ADAPTER_ADDR="${ADAPTER_ADDR:-127.0.0.1:3004}"
BRIDGE_ADDR="${BRIDGE_ADDR:-127.0.0.1:3005}"
SERVERS="${SERVERS:-hyper rustify fastify}"
WORKLOADS="${WORKLOADS:-static static-close param json echo-1k echo-64k}"
WARMUP="${WARMUP:-0s}"
SERVER_CPUS="${SERVER_CPUS:-}"
LOADGEN_CPUS="${LOADGEN_CPUS:-}"
SERVER_CPU_QUOTA="${SERVER_CPU_QUOTA:-}"
SERVER_MEMORY_MAX="${SERVER_MEMORY_MAX:-}"
LOADGEN_CPU_QUOTA="${LOADGEN_CPU_QUOTA:-}"
LOADGEN_MEMORY_MAX="${LOADGEN_MEMORY_MAX:-}"
SERVER_WORKERS="${SERVER_WORKERS:-}"
OHA_WORKERS="${OHA_WORKERS:-}"
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
RESULTS_DIR="${RESULTS_DIR:-$ROOT/benchmarks/results/raw/$STAMP-baselines}"

has_server() {
    case " $SERVERS " in
        *" $1 "*) return 0 ;;
        *) return 1 ;;
    esac
}

for server in $SERVERS; do
    case "$server" in
        hyper | rustify | fastify | bridge | adapter) ;;
        *)
            echo "error: unknown server '$server' in SERVERS" >&2
            exit 1
            ;;
    esac
done

for workload in $WORKLOADS; do
    case "$workload" in
        static | static-close | param | json | echo-1k | echo-64k) ;;
        *)
            echo "error: unknown workload '$workload' in WORKLOADS" >&2
            exit 1
            ;;
    esac
done

if ! command -v "$OHA" >/dev/null 2>&1; then
    echo "error: oha not found (OHA=$OHA). Install it with 'cargo install oha --locked' or set OHA." >&2
    exit 1
fi

if ! command -v node >/dev/null 2>&1; then
    echo "error: node is required to run the Fastify baseline and summarizer" >&2
    exit 1
fi

if [[ -n "$SERVER_CPUS" || -n "$LOADGEN_CPUS" ]] && ! command -v taskset >/dev/null 2>&1; then
    echo "error: taskset is required when SERVER_CPUS or LOADGEN_CPUS is set" >&2
    exit 1
fi

SERVER_SCOPE=()
LOADGEN_SCOPE=()
if [[ -n "$SERVER_CPU_QUOTA" || -n "$SERVER_MEMORY_MAX" ]]; then
    SERVER_SCOPE=(systemd-run --user --scope --quiet)
    if [[ -n "$SERVER_CPU_QUOTA" ]]; then
        SERVER_SCOPE+=(-p "CPUQuota=$SERVER_CPU_QUOTA")
    fi
    if [[ -n "$SERVER_MEMORY_MAX" ]]; then
        SERVER_SCOPE+=(-p "MemoryMax=$SERVER_MEMORY_MAX")
    fi
    SERVER_SCOPE+=(--)
fi
if [[ -n "$LOADGEN_CPU_QUOTA" || -n "$LOADGEN_MEMORY_MAX" ]]; then
    LOADGEN_SCOPE=(systemd-run --user --scope --quiet)
    if [[ -n "$LOADGEN_CPU_QUOTA" ]]; then
        LOADGEN_SCOPE+=(-p "CPUQuota=$LOADGEN_CPU_QUOTA")
    fi
    if [[ -n "$LOADGEN_MEMORY_MAX" ]]; then
        LOADGEN_SCOPE+=(-p "MemoryMax=$LOADGEN_MEMORY_MAX")
    fi
    LOADGEN_SCOPE+=(--)
fi

if ((${#SERVER_SCOPE[@]} + ${#LOADGEN_SCOPE[@]})); then
    if ! command -v systemd-run >/dev/null 2>&1; then
        echo "error: systemd-run is required when resource ceilings are set" >&2
        exit 1
    fi
    if ! systemd-run --user --scope --quiet \
        -p CPUQuota=100% -p MemoryMax=128M -- true >/dev/null 2>&1; then
        echo "error: could not create a systemd user scope with resource ceilings" >&2
        exit 1
    fi
fi

RAW_DIR="$RESULTS_DIR/raw"
LOG_DIR="$RESULTS_DIR/logs"
PAYLOAD_DIR="$RESULTS_DIR/payloads"
mkdir -p "$RAW_DIR" "$LOG_DIR" "$PAYLOAD_DIR"

SERVER_PID=""
cleanup() {
    if [[ -n "$SERVER_PID" ]] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT INT TERM

wait_for_server() {
    local url="$1"
    for _ in $(seq 1 100); do
        if curl -fsS -o /dev/null "$url" 2>/dev/null; then
            return 0
        fi
        sleep 0.1
    done
    echo "error: server at $url did not become ready" >&2
    return 1
}

start_hyper() {
    local -a prefix=()
    if [[ -n "$SERVER_CPUS" ]]; then prefix=(taskset -c "$SERVER_CPUS"); fi
    if [[ -n "$SERVER_WORKERS" ]]; then
        TOKIO_WORKER_THREADS="$SERVER_WORKERS" "${SERVER_SCOPE[@]}" "${prefix[@]}" \
            "$ROOT/target/release/hyper-baseline" "$HYPER_ADDR" >"$LOG_DIR/hyper.log" 2>&1 &
    else
        "${SERVER_SCOPE[@]}" "${prefix[@]}" \
            "$ROOT/target/release/hyper-baseline" "$HYPER_ADDR" >"$LOG_DIR/hyper.log" 2>&1 &
    fi
    SERVER_PID=$!
    wait_for_server "http://$HYPER_ADDR/static"
}

start_fastify() {
    local -a prefix=()
    if [[ -n "$SERVER_CPUS" ]]; then prefix=(taskset -c "$SERVER_CPUS"); fi
    "${SERVER_SCOPE[@]}" "${prefix[@]}" node \
        "$ROOT/benchmarks/node/fastify_baseline.mjs" "$FASTIFY_ADDR" >"$LOG_DIR/fastify.log" 2>&1 &
    SERVER_PID=$!
    wait_for_server "http://$FASTIFY_ADDR/static"
}

start_rustify() {
    local -a prefix=()
    if [[ -n "$SERVER_CPUS" ]]; then prefix=(taskset -c "$SERVER_CPUS"); fi
    if [[ -n "$SERVER_WORKERS" ]]; then
        TOKIO_WORKER_THREADS="$SERVER_WORKERS" "${SERVER_SCOPE[@]}" "${prefix[@]}" \
            "$ROOT/target/release/rustify-engine-baseline" "$RUSTIFY_ADDR" >"$LOG_DIR/rustify.log" 2>&1 &
    else
        "${SERVER_SCOPE[@]}" "${prefix[@]}" \
            "$ROOT/target/release/rustify-engine-baseline" "$RUSTIFY_ADDR" >"$LOG_DIR/rustify.log" 2>&1 &
    fi
    SERVER_PID=$!
    wait_for_server "http://$RUSTIFY_ADDR/static"
}

start_bridge() {
    local -a prefix=()
    if [[ -n "$SERVER_CPUS" ]]; then prefix=(taskset -c "$SERVER_CPUS"); fi
    "${SERVER_SCOPE[@]}" "${prefix[@]}" node \
        "$ROOT/benchmarks/node/rustify_node_baseline.mjs" "$BRIDGE_ADDR" >"$LOG_DIR/bridge.log" 2>&1 &
    SERVER_PID=$!
    wait_for_server "http://$BRIDGE_ADDR/static"
}

start_adapter() {
    local -a prefix=()
    if [[ -n "$SERVER_CPUS" ]]; then prefix=(taskset -c "$SERVER_CPUS"); fi
    "${SERVER_SCOPE[@]}" "${prefix[@]}" node \
        "$ROOT/benchmarks/node/rustify_adapter_baseline.mjs" "$ADAPTER_ADDR" >"$LOG_DIR/adapter.log" 2>&1 &
    SERVER_PID=$!
    wait_for_server "http://$ADAPTER_ADDR/static"
}

stop_server() {
    if [[ -n "$SERVER_PID" ]] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    SERVER_PID=""
}

run_workload() {
    local label="$1"
    local trial="$2"
    local workload="$3"
    local base_url="$4"
    shift 4

    local out="$RAW_DIR/$label/${label}__${workload}__t${trial}.json"
    mkdir -p "$(dirname "$out")"

    echo "  $label / $workload / trial $trial"
    local -a prefix=()
    if [[ -n "$LOADGEN_CPUS" ]]; then prefix=(taskset -c "$LOADGEN_CPUS"); fi
    local -a worker_args=()
    if [[ -n "$OHA_WORKERS" ]]; then worker_args=(--worker-threads "$OHA_WORKERS"); fi

    "${LOADGEN_SCOPE[@]}" "${prefix[@]}" "$OHA" \
        "${worker_args[@]}" \
        --no-tui \
        -z "$DURATION" \
        -c "$CONNECTIONS" \
        -t "$REQUEST_TIMEOUT" \
        --output-format json \
        -o "$out" \
        "$@" \
        "$base_url" >"${out%.json}.log" 2>&1
}

warmup_server() {
    local label="$1"
    local base_url="$2"

    if [[ "$WARMUP" == "0s" || -z "$WARMUP" ]]; then
        return 0
    fi

    local -a prefix=()
    if [[ -n "$LOADGEN_CPUS" ]]; then prefix=(taskset -c "$LOADGEN_CPUS"); fi
    local -a worker_args=()
    if [[ -n "$OHA_WORKERS" ]]; then worker_args=(--worker-threads "$OHA_WORKERS"); fi

    echo "  $label / warmup / static / $WARMUP"
    "${LOADGEN_SCOPE[@]}" "${prefix[@]}" "$OHA" \
        "${worker_args[@]}" \
        --no-tui \
        -z "$WARMUP" \
        -c "$CONNECTIONS" \
        -t "$REQUEST_TIMEOUT" \
        "$base_url/static" >"$LOG_DIR/$label.warmup.log" 2>&1
}

measure_trial() {
    local label="$1"
    local base_url="$2"
    local trial="$3"

    for workload in $WORKLOADS; do
        case "$workload" in
            static)
                run_workload "$label" "$trial" "static" "$base_url/static"
                ;;
            static-close)
                run_workload "$label" "$trial" "static-close" "$base_url/static" --disable-keepalive
                ;;
            param)
                run_workload "$label" "$trial" "param" "$base_url/users/42"
                ;;
            json)
                run_workload "$label" "$trial" "json" "$base_url/json"
                ;;
            echo-1k)
                run_workload "$label" "$trial" "echo-1k" "$base_url/echo" \
                    -m POST -T application/octet-stream -D "$PAYLOAD_DIR/echo-1k.bin"
                ;;
            echo-64k)
                run_workload "$label" "$trial" "echo-64k" "$base_url/echo" \
                    -m POST -T application/octet-stream -D "$PAYLOAD_DIR/echo-64k.bin"
                ;;
        esac
    done
}

head -c 1024 /dev/zero | tr '\0' 'a' >"$PAYLOAD_DIR/echo-1k.bin"
head -c 65536 /dev/zero | tr '\0' 'a' >"$PAYLOAD_DIR/echo-64k.bin"

echo "Building benchmark servers..."
cargo build --manifest-path "$ROOT/Cargo.toml" --release -p rustify-benchmarks \
    --bin hyper-baseline --bin rustify-engine-baseline >/dev/null

if has_server fastify || has_server bridge || has_server adapter; then
    echo "Installing JavaScript dependencies..."
    (cd "$ROOT" && pnpm install --frozen-lockfile --reporter=silent)
fi

if has_server bridge; then
    echo "Building experimental Rustify N-API bridge..."
    (cd "$ROOT" && node benchmarks/node/build-bridge-addon.mjs >/dev/null)
fi

if has_server adapter; then
    echo "Building Rustify Node adapter..."
    (cd "$ROOT" && pnpm --filter rustify-node build >/dev/null)
fi

if ((${#SERVER_SCOPE[@]} + ${#LOADGEN_SCOPE[@]})); then
    RESOURCE_SCOPE_MECHANISM="systemd user scope (cgroup v2)"
else
    RESOURCE_SCOPE_MECHANISM="none"
fi

{
    echo "date_utc: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "git_head: $(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo none)"
    echo "git_dirty: $(if git -C "$ROOT" status --porcelain 2>/dev/null | grep -q .; then echo yes; else echo no; fi)"
    echo "host: $(uname -srm)"
    echo "cpu: $(lscpu | sed -n 's/^Model name:[[:space:]]*//p' | head -1)"
    echo "logical_cpus: $(nproc)"
    echo "loadavg_start: $(cut -d' ' -f1-3 /proc/loadavg)"
    echo "rustc: $(rustc --version)"
    echo "node: $(node --version)"
    echo "pnpm: $(pnpm --version)"
    echo "oha: $("$OHA" --version)"
    echo "hyper: 1.13.1"
    echo "rustify: engine baseline from the current workspace"
    echo "bridge: experimental raw N-API bridge baseline (prebuilt responses)"
    echo "adapter: Node-native TypeScript adapter public API baseline"
    echo "node_handlers: ${RUSTIFY_NODE_ASYNC_HANDLERS:-async}"
    echo "node_bridge_handoff: ${RUSTIFY_NODE_ASYNC_HANDOFF:-sync}"
    echo "fastify: $(node -p "require('$ROOT/benchmarks/node/node_modules/fastify/package.json').version" 2>/dev/null || echo unknown)"
    echo "servers: $SERVERS"
    echo "workloads: $WORKLOADS"
    echo "warmup: $WARMUP"
    echo "server_cpus: ${SERVER_CPUS:-unpinned}"
    echo "loadgen_cpus: ${LOADGEN_CPUS:-unpinned}"
    echo "server_cpu_quota: ${SERVER_CPU_QUOTA:-unbounded}"
    echo "server_memory_max: ${SERVER_MEMORY_MAX:-unbounded}"
    echo "loadgen_cpu_quota: ${LOADGEN_CPU_QUOTA:-unbounded}"
    echo "loadgen_memory_max: ${LOADGEN_MEMORY_MAX:-unbounded}"
    echo "resource_scope_mechanism: $RESOURCE_SCOPE_MECHANISM"
    echo "server_workers: ${SERVER_WORKERS:-runtime default}"
    echo "oha_workers: ${OHA_WORKERS:-oha default}"
    echo "schedule: interleaved by trial, direction alternates"
    echo "duration: $DURATION"
    echo "connections: $CONNECTIONS"
    echo "trials: $TRIALS"
    echo "request_timeout: $REQUEST_TIMEOUT"
    echo "payloads: echo-1k=1024 bytes, echo-64k=65536 bytes"
    echo "keepalive: enabled except static-close"
} >"$RESULTS_DIR/metadata.txt"

read -r -a SERVER_LIST <<<"$SERVERS"
SERVER_COUNT="${#SERVER_LIST[@]}"
for trial in $(seq 1 "$TRIALS"); do
    for ((position = 0; position < SERVER_COUNT; position++)); do
        if ((trial % 2 == 0)); then
            server="${SERVER_LIST[$((SERVER_COUNT - 1 - position))]}"
        else
            server="${SERVER_LIST[$position]}"
        fi

        echo "Trial $trial: $server"
        case "$server" in
            hyper)
                start_hyper
                warmup_server hyper "http://$HYPER_ADDR"
                measure_trial hyper "http://$HYPER_ADDR" "$trial"
                ;;
            rustify)
                start_rustify
                warmup_server rustify "http://$RUSTIFY_ADDR"
                measure_trial rustify "http://$RUSTIFY_ADDR" "$trial"
                ;;
            fastify)
                start_fastify
                warmup_server fastify "http://$FASTIFY_ADDR"
                measure_trial fastify "http://$FASTIFY_ADDR" "$trial"
                ;;
            bridge)
                start_bridge
                warmup_server bridge "http://$BRIDGE_ADDR"
                measure_trial bridge "http://$BRIDGE_ADDR" "$trial"
                ;;
            adapter)
                start_adapter
                warmup_server adapter "http://$ADAPTER_ADDR"
                measure_trial adapter "http://$ADAPTER_ADDR" "$trial"
                ;;
        esac
        stop_server
    done
done

echo "loadavg_end: $(cut -d' ' -f1-3 /proc/loadavg)" >>"$RESULTS_DIR/metadata.txt"

SUMMARY="$RESULTS_DIR/summary.md"
node "$ROOT/benchmarks/scripts/summarize.mjs" "$RAW_DIR" >"$SUMMARY"
echo
cat "$SUMMARY"
echo
echo "Raw results: $RESULTS_DIR"
