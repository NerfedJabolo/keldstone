#!/usr/bin/env bash
# Run pre-registered TLS/HTTP2 performance baselines.
#
# PROTOCOL=h2  : HTTP/2 over TLS (Rust rustls/h2, Node http2)
# PROTOCOL=tls : HTTP/1.1 over TLS (Node https)
#
# Raw oha JSON and logs go under benchmarks/results/raw/ (gitignored).
# The summary table is printed to stdout and saved next to the raw data.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OHA="${OHA:-oha}"
PROTOCOL="${PROTOCOL:-h2}"
DURATION="${DURATION:-5s}"
TRIALS="${TRIALS:-7}"
REQUEST_TIMEOUT="${REQUEST_TIMEOUT:-30s}"
WARMUP="${WARMUP:-0s}"
WARMUP_WORKLOADS="${WARMUP_WORKLOADS:-}"
SERVER_CPUS="${SERVER_CPUS:-}"
LOADGEN_CPUS="${LOADGEN_CPUS:-}"
SERVER_WORKERS="${SERVER_WORKERS:-}"
OHA_WORKERS="${OHA_WORKERS:-}"
SERVER_RESOURCE_SAMPLE="${SERVER_RESOURCE_SAMPLE:-1}"

case "$PROTOCOL" in
    h2)
        SERVERS="${SERVERS:-hyper-h2 keldstone-h2}"
        CONNECTIONS="${CONNECTIONS:-8}"
        PARALLEL_STREAMS="${PARALLEL_STREAMS:-8}"
        WORKLOADS="${WORKLOADS:-static param json echo-1k echo-64k}"
        STAMP_SUFFIX="http2-baselines"
        ;;
    tls)
        SERVERS="${SERVERS:-adapter-tls fastify-tls}"
        CONNECTIONS="${CONNECTIONS:-64}"
        PARALLEL_STREAMS=""
        WORKLOADS="${WORKLOADS:-json}"
        STAMP_SUFFIX="tls-baselines"
        ;;
    *)
        echo "error: PROTOCOL must be h2 or tls" >&2
        exit 1
        ;;
esac

STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
RESULTS_DIR="${RESULTS_DIR:-$ROOT/benchmarks/results/raw/$STAMP-$STAMP_SUFFIX}"
RAW_DIR="$RESULTS_DIR/raw"
LOG_DIR="$RESULTS_DIR/logs"
PAYLOAD_DIR="$RESULTS_DIR/payloads"
TLS_DIR="$RESULTS_DIR/tls"
mkdir -p "$RAW_DIR" "$LOG_DIR" "$PAYLOAD_DIR" "$TLS_DIR"

HYPER_H2_ADDR="${HYPER_H2_ADDR:-127.0.0.1:3101}"
KELDSTONE_H2_ADDR="${KELDSTONE_H2_ADDR:-127.0.0.1:3102}"
FRAMEWORK_H2_ADDR="${FRAMEWORK_H2_ADDR:-127.0.0.1:3103}"
ADAPTER_TLS_ADDR="${ADAPTER_TLS_ADDR:-127.0.0.1:3104}"
FASTIFY_TLS_ADDR="${FASTIFY_TLS_ADDR:-127.0.0.1:3105}"
ADAPTER_H2_ADDR="${ADAPTER_H2_ADDR:-127.0.0.1:3106}"
FASTIFY_H2_ADDR="${FASTIFY_H2_ADDR:-127.0.0.1:3107}"

has_server() {
    case " $SERVERS " in
        *" $1 "*) return 0 ;;
        *) return 1 ;;
    esac
}

label_mode() {
    case "$1" in
        *-h2) echo "h2" ;;
        *-tls) echo "https" ;;
        *) return 1 ;;
    esac
}

label_addr() {
    case "$1" in
        hyper-h2) echo "$HYPER_H2_ADDR" ;;
        keldstone-h2) echo "$KELDSTONE_H2_ADDR" ;;
        framework-h2) echo "$FRAMEWORK_H2_ADDR" ;;
        adapter-tls) echo "$ADAPTER_TLS_ADDR" ;;
        fastify-tls) echo "$FASTIFY_TLS_ADDR" ;;
        adapter-h2) echo "$ADAPTER_H2_ADDR" ;;
        fastify-h2) echo "$FASTIFY_H2_ADDR" ;;
        *) return 1 ;;
    esac
}

for server in $SERVERS; do
    case "$server" in
        hyper-h2 | keldstone-h2 | framework-h2)
            [[ "$PROTOCOL" == "h2" ]] || {
                echo "error: $server requires PROTOCOL=h2" >&2
                exit 1
            }
            ;;
        adapter-h2 | fastify-h2)
            [[ "$PROTOCOL" == "h2" ]] || {
                echo "error: $server requires PROTOCOL=h2" >&2
                exit 1
            }
            ;;
        adapter-tls | fastify-tls)
            [[ "$PROTOCOL" == "tls" ]] || {
                echo "error: $server requires PROTOCOL=tls" >&2
                exit 1
            }
            ;;
        *)
            echo "error: unknown server '$server' for PROTOCOL=$PROTOCOL" >&2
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
    if [[ "$workload" == "static-close" && "$PROTOCOL" == "h2" ]]; then
        echo "error: static-close is not valid for HTTP/2 baselines" >&2
        exit 1
    fi
done

if [[ "$WARMUP_WORKLOADS" == "all" ]]; then
    WARMUP_WORKLOADS="$WORKLOADS"
fi
for workload in $WARMUP_WORKLOADS; do
    case "$workload" in
        static | static-close | param | json | echo-1k | echo-64k) ;;
        *)
            echo "error: unknown workload '$workload' in WARMUP_WORKLOADS" >&2
            exit 1
            ;;
    esac
done

if ! command -v "$OHA" >/dev/null 2>&1; then
    echo "error: oha not found (OHA=$OHA)" >&2
    exit 1
fi
if ! command -v node >/dev/null 2>&1; then
    echo "error: node is required for probes and summaries" >&2
    exit 1
fi
if ! command -v openssl >/dev/null 2>&1; then
    echo "error: openssl is required to generate an ephemeral TLS certificate" >&2
    exit 1
fi

if [[ -n "$SERVER_CPUS" || -n "$LOADGEN_CPUS" ]] && ! command -v taskset >/dev/null 2>&1; then
    echo "error: taskset is required when SERVER_CPUS or LOADGEN_CPUS is set" >&2
    exit 1
fi

case "$SERVER_RESOURCE_SAMPLE" in
    0 | 1) ;;
    *)
        echo "error: SERVER_RESOURCE_SAMPLE must be 0 or 1" >&2
        exit 1
        ;;
esac
CLK_TCK="$(getconf CLK_TCK 2>/dev/null || echo 100)"

if [[ -n "${KELDSTONE_BENCH_TLS_CERT:-}" || -n "${KELDSTONE_BENCH_TLS_KEY:-}" ]]; then
    if [[ -z "${KELDSTONE_BENCH_TLS_CERT:-}" || -z "${KELDSTONE_BENCH_TLS_KEY:-}" ]]; then
        echo "error: set both KELDSTONE_BENCH_TLS_CERT and KELDSTONE_BENCH_TLS_KEY, or neither" >&2
        exit 1
    fi
    TLS_CERT="$KELDSTONE_BENCH_TLS_CERT"
    TLS_KEY="$KELDSTONE_BENCH_TLS_KEY"
else
    TLS_CERT="$TLS_DIR/localhost-cert.pem"
    TLS_KEY="$TLS_DIR/localhost-key.pem"
    openssl req -x509 -newkey rsa:2048 -nodes \
        -keyout "$TLS_KEY" -out "$TLS_CERT" -days 1 \
        -subj "/CN=localhost" \
        -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
        >/dev/null 2>&1
fi
export KELDSTONE_BENCH_TLS_CERT="$TLS_CERT"
export KELDSTONE_BENCH_TLS_KEY="$TLS_KEY"

head -c 1024 /dev/zero | tr '\0' 'a' >"$PAYLOAD_DIR/echo-1k.bin"
head -c 65536 /dev/zero | tr '\0' 'a' >"$PAYLOAD_DIR/echo-64k.bin"

if has_server hyper-h2 || has_server keldstone-h2 || has_server framework-h2; then
    echo "Building Rust TLS/HTTP2 benchmark servers..."
    cargo build --manifest-path "$ROOT/Cargo.toml" --release -p keldstone-benchmarks \
        --features tls-http2 \
        --bin hyper-http2-baseline \
        --bin keldstone-http2-engine-baseline \
        --bin keldstone-http2-framework-baseline >/dev/null
fi

if has_server adapter-tls || has_server fastify-tls ||
    has_server adapter-h2 || has_server fastify-h2; then
    echo "Installing JavaScript dependencies and building the adapter..."
    (cd "$ROOT" && pnpm install --frozen-lockfile --reporter=silent)
    if has_server adapter-tls || has_server adapter-h2; then
        (cd "$ROOT" && pnpm --filter keldstone-node build >/dev/null)
    fi
fi

read_proc_cpu_ticks() {
    local pid="$1"
    local stat
    [[ -n "$pid" && -r "/proc/$pid/stat" ]] || {
        printf '0\n'
        return 0
    }
    stat="$(<"/proc/$pid/stat")"
    stat="${stat##*) }"
    awk '{ print $12 + $13 }' <<<"$stat"
}

read_status_kb() {
    local pid="$1"
    local key="$2"
    local value
    [[ -n "$pid" && -r "/proc/$pid/status" ]] || {
        printf '0\n'
        return 0
    }
    value="$(awk -v key="$key" '$1 == key ":" { print $2; exit }' "/proc/$pid/status")"
    printf '%s\n' "${value:-0}"
}

SERVER_PID=""
cleanup() {
    if [[ -n "$SERVER_PID" ]] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT INT TERM

wait_for_server() {
    local label="$1"
    local mode
    mode="$(label_mode "$label")"
    local url="https://$(label_addr "$label")"
    for _ in $(seq 1 100); do
        if node "$ROOT/benchmarks/scripts/probe-tls.mjs" "$mode" "$url" >/dev/null 2>&1; then
            return 0
        fi
        if [[ -n "$SERVER_PID" ]] && ! kill -0 "$SERVER_PID" 2>/dev/null; then
            echo "error: server '$label' exited before becoming ready" >&2
            return 1
        fi
        sleep 0.1
    done
    echo "error: server '$label' at $url did not become ready" >&2
    return 1
}

start_hyper_h2() {
    local -a prefix=()
    if [[ -n "$SERVER_CPUS" ]]; then prefix=(taskset -c "$SERVER_CPUS"); fi
    env KELDSTONE_BENCH_TLS_CERT="$TLS_CERT" KELDSTONE_BENCH_TLS_KEY="$TLS_KEY" \
        "${prefix[@]}" "$ROOT/target/release/hyper-http2-baseline" \
        "$HYPER_H2_ADDR" >"$LOG_DIR/hyper-h2.log" 2>&1 &
    SERVER_PID=$!
    wait_for_server hyper-h2
}

start_keldstone_h2() {
    local -a prefix=()
    if [[ -n "$SERVER_CPUS" ]]; then prefix=(taskset -c "$SERVER_CPUS"); fi
    if [[ -n "$SERVER_WORKERS" ]]; then
        env TOKIO_WORKER_THREADS="$SERVER_WORKERS" \
            KELDSTONE_BENCH_TLS_CERT="$TLS_CERT" KELDSTONE_BENCH_TLS_KEY="$TLS_KEY" \
            "${prefix[@]}" "$ROOT/target/release/keldstone-http2-engine-baseline" \
            "$KELDSTONE_H2_ADDR" >"$LOG_DIR/keldstone-h2.log" 2>&1 &
    else
        env KELDSTONE_BENCH_TLS_CERT="$TLS_CERT" KELDSTONE_BENCH_TLS_KEY="$TLS_KEY" \
            "${prefix[@]}" "$ROOT/target/release/keldstone-http2-engine-baseline" \
            "$KELDSTONE_H2_ADDR" >"$LOG_DIR/keldstone-h2.log" 2>&1 &
    fi
    SERVER_PID=$!
    wait_for_server keldstone-h2
}

start_framework_h2() {
    local -a prefix=()
    if [[ -n "$SERVER_CPUS" ]]; then prefix=(taskset -c "$SERVER_CPUS"); fi
    if [[ -n "$SERVER_WORKERS" ]]; then
        env TOKIO_WORKER_THREADS="$SERVER_WORKERS" \
            KELDSTONE_BENCH_TLS_CERT="$TLS_CERT" KELDSTONE_BENCH_TLS_KEY="$TLS_KEY" \
            "${prefix[@]}" "$ROOT/target/release/keldstone-http2-framework-baseline" \
            "$FRAMEWORK_H2_ADDR" >"$LOG_DIR/framework-h2.log" 2>&1 &
    else
        env KELDSTONE_BENCH_TLS_CERT="$TLS_CERT" KELDSTONE_BENCH_TLS_KEY="$TLS_KEY" \
            "${prefix[@]}" "$ROOT/target/release/keldstone-http2-framework-baseline" \
            "$FRAMEWORK_H2_ADDR" >"$LOG_DIR/framework-h2.log" 2>&1 &
    fi
    SERVER_PID=$!
    wait_for_server framework-h2
}

start_adapter() {
    local label="$1"
    local addr
    local transport
    addr="$(label_addr "$label")"
    case "$label" in
        adapter-tls) transport="https" ;;
        adapter-h2) transport="http2" ;;
    esac
    local -a prefix=()
    if [[ -n "$SERVER_CPUS" ]]; then prefix=(taskset -c "$SERVER_CPUS"); fi
    env KELDSTONE_NODE_TRANSPORT="$transport" \
        KELDSTONE_BENCH_TLS_CERT="$TLS_CERT" KELDSTONE_BENCH_TLS_KEY="$TLS_KEY" \
        "${prefix[@]}" node "$ROOT/benchmarks/node/keldstone_adapter_baseline.mjs" "$addr" \
        >"$LOG_DIR/$label.log" 2>&1 &
    SERVER_PID=$!
    wait_for_server "$label"
}

start_fastify() {
    local label="$1"
    local addr
    local transport
    addr="$(label_addr "$label")"
    case "$label" in
        fastify-tls) transport="https" ;;
        fastify-h2) transport="http2" ;;
    esac
    local -a prefix=()
    if [[ -n "$SERVER_CPUS" ]]; then prefix=(taskset -c "$SERVER_CPUS"); fi
    env FASTIFY_TRANSPORT="$transport" \
        KELDSTONE_BENCH_TLS_CERT="$TLS_CERT" KELDSTONE_BENCH_TLS_KEY="$TLS_KEY" \
        "${prefix[@]}" node "$ROOT/benchmarks/node/fastify_baseline.mjs" "$addr" \
        >"$LOG_DIR/$label.log" 2>&1 &
    SERVER_PID=$!
    wait_for_server "$label"
}

stop_server() {
    if [[ -n "$SERVER_PID" ]] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    SERVER_PID=""
}

oha_protocol_args() {
    local label="$1"
    local mode
    mode="$(label_mode "$label")"
    if [[ "$mode" == "h2" ]]; then
        printf '%s\n' --insecure --http2 -p "$PARALLEL_STREAMS"
    else
        printf '%s\n' --insecure
    fi
}

run_workload() {
    local label="$1"
    local trial="$2"
    local workload="$3"
    local target="$4"
    shift 4
    local out="$RAW_DIR/$label/${label}__${workload}__t${trial}.json"
    mkdir -p "$(dirname "$out")"
    echo "  $label / $workload / trial $trial"
    local -a prefix=()
    if [[ -n "$LOADGEN_CPUS" ]]; then prefix=(taskset -c "$LOADGEN_CPUS"); fi
    local -a worker_args=()
    if [[ -n "$OHA_WORKERS" ]]; then worker_args=(--worker-threads "$OHA_WORKERS"); fi
    local -a protocol_args=()
    while IFS= read -r arg; do protocol_args+=("$arg"); done < <(oha_protocol_args "$label")

    local cpu_start=0
    if [[ "$SERVER_RESOURCE_SAMPLE" == "1" ]]; then
        cpu_start="$(read_proc_cpu_ticks "$SERVER_PID")"
    fi
    "${prefix[@]}" "$OHA" \
        "${worker_args[@]}" \
        --no-tui \
        -z "$DURATION" \
        -c "$CONNECTIONS" \
        -t "$REQUEST_TIMEOUT" \
        "${protocol_args[@]}" \
        --output-format json \
        -o "$out" \
        "$@" \
        "$target" >"${out%.json}.log" 2>&1
    if [[ "$SERVER_RESOURCE_SAMPLE" == "1" ]]; then
        local cpu_end rss_end hwm_end
        cpu_end="$(read_proc_cpu_ticks "$SERVER_PID")"
        rss_end="$(read_status_kb "$SERVER_PID" VmRSS)"
        hwm_end="$(read_status_kb "$SERVER_PID" VmHWM)"
        cat >"${out%.json}.resources.json" <<EOF
{
  "label": "$label",
  "workload": "$workload",
  "trial": $trial,
  "clock_ticks": $CLK_TCK,
  "cpu_ticks": $((cpu_end - cpu_start)),
  "rss_end_kb": $rss_end,
  "vmhwm_kb": $hwm_end
}
EOF
    fi
}

warmup_server() {
    local label="$1"
    if [[ "$WARMUP" == "0s" || -z "$WARMUP" ]]; then
        return 0
    fi
    local base="https://$(label_addr "$label")"
    local -a prefix=()
    if [[ -n "$LOADGEN_CPUS" ]]; then prefix=(taskset -c "$LOADGEN_CPUS"); fi
    local -a worker_args=()
    if [[ -n "$OHA_WORKERS" ]]; then worker_args=(--worker-threads "$OHA_WORKERS"); fi
    local -a protocol_args=()
    while IFS= read -r arg; do protocol_args+=("$arg"); done < <(oha_protocol_args "$label")
    local warmup_workloads=()
    if [[ -n "$WARMUP_WORKLOADS" ]]; then
        read -r -a warmup_workloads <<<"$WARMUP_WORKLOADS"
    else
        warmup_workloads=(static)
    fi
    local workload
    for workload in "${warmup_workloads[@]}"; do
        local -a target_args=()
        case "$workload" in
            static) target_args=("$base/static") ;;
            static-close)
                target_args=("$base/static" --disable-keepalive)
                ;;
            param) target_args=("$base/users/42") ;;
            json) target_args=("$base/json") ;;
            echo-1k)
                target_args=("$base/echo" -m POST -T application/octet-stream -D "$PAYLOAD_DIR/echo-1k.bin")
                ;;
            echo-64k)
                target_args=("$base/echo" -m POST -T application/octet-stream -D "$PAYLOAD_DIR/echo-64k.bin")
                ;;
        esac
        echo "  $label / warmup / $workload / $WARMUP"
        "${prefix[@]}" "$OHA" \
            "${worker_args[@]}" \
            --no-tui \
            -z "$WARMUP" \
            -c "$CONNECTIONS" \
            -t "$REQUEST_TIMEOUT" \
            "${protocol_args[@]}" \
            "${target_args[@]}" >"$LOG_DIR/$label.warmup.$workload.log" 2>&1
    done
}

measure_trial() {
    local label="$1"
    local trial="$2"
    local base="https://$(label_addr "$label")"
    for workload in $WORKLOADS; do
        case "$workload" in
            static)
                run_workload "$label" "$trial" static "$base/static"
                ;;
            static-close)
                run_workload "$label" "$trial" static-close "$base/static" --disable-keepalive
                ;;
            param)
                run_workload "$label" "$trial" param "$base/users/42"
                ;;
            json)
                run_workload "$label" "$trial" json "$base/json"
                ;;
            echo-1k)
                run_workload "$label" "$trial" echo-1k "$base/echo" \
                    -m POST -T application/octet-stream -D "$PAYLOAD_DIR/echo-1k.bin"
                ;;
            echo-64k)
                run_workload "$label" "$trial" echo-64k "$base/echo" \
                    -m POST -T application/octet-stream -D "$PAYLOAD_DIR/echo-64k.bin"
                ;;
        esac
    done
}

{
    echo "protocol: $PROTOCOL"
    echo "date_utc: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "git_head: $(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo none)"
    echo "git_dirty: $(if git -C "$ROOT" status --porcelain 2>/dev/null | grep -q .; then echo yes; else echo no; fi)"
    echo "host: $(uname -srm)"
    echo "cpu: $(lscpu | sed -n 's/^Model name:[[:space:]]*//p' | head -1)"
    echo "logical_cpus: $(nproc)"
    echo "loadavg_start: $(cut -d' ' -f1-3 /proc/loadavg)"
    echo "rustc: $(rustc --version 2>/dev/null || echo unavailable)"
    echo "node: $(node --version)"
    echo "pnpm: $(pnpm --version 2>/dev/null || echo unavailable)"
    echo "oha: $("$OHA" --version)"
    echo "tls_cert_sha256: $(sha256sum "$TLS_CERT" | awk '{print $1}')"
    echo "servers: $SERVERS"
    echo "workloads: $WORKLOADS"
    echo "warmup: $WARMUP"
    echo "warmup_workloads: ${WARMUP_WORKLOADS:-static}"
    echo "server_cpus: ${SERVER_CPUS:-unpinned}"
    echo "loadgen_cpus: ${LOADGEN_CPUS:-unpinned}"
    echo "server_workers: ${SERVER_WORKERS:-runtime default}"
    echo "oha_workers: ${OHA_WORKERS:-oha default}"
    echo "server_resource_sample: ${SERVER_RESOURCE_SAMPLE}"
    echo "schedule: interleaved by trial, direction alternates"
    echo "duration: $DURATION"
    echo "connections: $CONNECTIONS"
    if [[ "$PROTOCOL" == "h2" ]]; then
        echo "parallel_streams_per_connection: $PARALLEL_STREAMS"
    fi
    echo "trials: $TRIALS"
    echo "request_timeout: $REQUEST_TIMEOUT"
    echo "payloads: echo-1k=1024 bytes, echo-64k=65536 bytes"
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
            hyper-h2) start_hyper_h2 ;;
            keldstone-h2) start_keldstone_h2 ;;
            framework-h2) start_framework_h2 ;;
            adapter-tls | adapter-h2) start_adapter "$server" ;;
            fastify-tls | fastify-h2) start_fastify "$server" ;;
        esac
        warmup_server "$server"
        measure_trial "$server" "$trial"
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
