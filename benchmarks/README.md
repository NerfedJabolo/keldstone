# Benchmarks

The benchmark harness exists to make performance gates reproducible, not to
produce marketing numbers. Every server measured by this harness answers the
same workload bytes for the same request, under the same host and load
configuration.

## Reference servers

- `target/release/hyper-baseline` (`benchmarks/src/bin/hyper_baseline.rs`):
  a minimal hyper 1.x HTTP/1.1 server with no framework layer. This is the
  primary engine baseline.
- `target/release/keldstone-engine-baseline`
  (`benchmarks/src/bin/keldstone_engine_baseline.rs`): the in-house engine over
  the raw `Service` seam, with the same fixture routes and no framework router
  or typed context.
- `target/release/keldstone-baseline`
  (`benchmarks/src/bin/keldstone_framework_baseline.rs`): the typed `keldstone`
  framework on the same routes, including its router, typed input decoding,
  context, timeout/panic boundary, and handler dispatch. The echo route is raw
  so it can preserve the exact octet-stream bytes; its request snapshot copies
  the body, which is part of that baseline's cost.
- `target/release/hyper-http2-baseline`,
  `target/release/keldstone-http2-engine-baseline`, and
  `target/release/keldstone-http2-framework-baseline`: the TLS/HTTP2 baselines.
  They are built with `--features tls-http2`; the H1 baselines keep their
  default-feature build. They serve ALPN `h2` over TLS with the same reference
  routes.
- `benchmarks/node/fastify_baseline.mjs`: an idiomatic Fastify 5 server. This
  is the baseline for the Node adapter gate. `FASTIFY_TRANSPORT=https|http2`
  selects HTTPS HTTP/1.1 or secure HTTP/2 using the shared benchmark
  certificate.
- `benchmarks/node/keldstone_node_baseline.mjs`: the experimental raw N-API
  bridge with prebuilt response objects, retained from the M5 bridge spike.
  It is not part of the shipped adapter. Build the addon with
  `node benchmarks/node/build-bridge-addon.mjs`.
- `benchmarks/node/keldstone_adapter_baseline.mjs`: the public `keldstone-node`
  TypeScript adapter on its Node-native HTTP fallback. Handlers are
  asynchronous by default to match the Fastify baseline;
  `KELDSTONE_NODE_ASYNC_HANDLERS=0` measures the synchronous handler path.
  `KELDSTONE_NODE_TRANSPORT=https|http2|h2c` selects the adapter transport.

All server baselines expose these routes and bytes:

| Method | Path | Response |
|---|---|---|
| GET | `/static` | `hello from keldstone\n`, `text/plain; charset=utf-8` |
| GET | `/json` | `{"message":"hello","items":[1,2,3]}`, `application/json` |
| GET | `/users/42` | parameterized JSON route |
| POST | `/echo` | request body echoed as `application/octet-stream` |

The hyper baseline uses one Tokio task per connection, hyper's HTTP/1.1 server
with keep-alive, and hand-written route matching. It does not set a body limit.
The Keldstone engine baseline uses default `ServerConfig` limits, timeouts, and
one task per connection over the in-house parser/writer; it performs the same
hand-written route matching and copies echoed bodies because raw responses are
owned.
The framework baseline additionally exercises `App` route dispatch, typed
context construction, endpoint future boxing, the handler timeout, and the
panic boundary.
The raw bridge exposes the route bytes through the Rust engine and a Node
main-thread dispatch. The shipped TypeScript adapter exposes the same route
bytes on Node's built-in HTTP server. Both use Keldstone's `{id}` route syntax;
Fastify uses its `:id` syntax internally.

Fastify uses its default HTTP/1.1 server, a `*` content-type parser for raw
echo bodies, and a 16 MiB body limit. Differences in framework defaults are
part of what the baselines represent; the configuration is recorded so the
same baselines are used for every comparison.

## Running

Prerequisites:

- Rust toolchain from `rust-toolchain.toml`
- Node.js and pnpm (the workspace lockfile pins Fastify)
- [oha](https://github.com/hatoo/oha) 1.x, for example `cargo install oha --locked`
- OpenSSL CLI for TLS/HTTP2 runs (unless `KELDSTONE_BENCH_TLS_CERT` and
  `KELDSTONE_BENCH_TLS_KEY` point at an existing certificate/key pair)

If `oha` is not on `PATH`, set `OHA=/path/to/oha`.

```sh
OHA=/path/to/oha TRIALS=3 DURATION=5s \
  benchmarks/scripts/run-baselines.sh
```

The script:

1. Builds the hyper, Keldstone engine, and typed-framework baselines in release
   mode.
2. Installs the Fastify baseline from the frozen pnpm lockfile when Fastify is
   selected, builds the experimental N-API addon only when the `bridge` server
   is selected, and builds the TypeScript adapter when `adapter` is selected.
3. Runs trials with servers interleaved: only one server is resident at a time,
   but the order rotates every trial so time-varying background load does not
   always favor the same server.
4. Optionally runs warmups before the measured workloads when `WARMUP` is set.
   By default it warms `/static` only. `WARMUP_WORKLOADS=all` warms every
   measured workload, or a whitespace-separated list warms that subset. The
   summarized tables use the median of the trials, plus paired-trial ratios for
   known server pairs.
5. Saves raw oha JSON, server logs, payloads, environment metadata, and a
   markdown summary under `benchmarks/results/raw/<timestamp>-baselines/`.
   That directory is gitignored; curated reports live directly in
   `benchmarks/results/`.

Defaults: 5 s per trial, 64 connections, 3 trials, 30 s per-request timeout.
Workloads run in this order: `static`, `static-close` (keep-alive disabled),
`param`, `json`, `echo-1k`, `echo-64k`. By default the selected servers are
`hyper keldstone fastify`.

Useful environment overrides: `DURATION`, `CONNECTIONS`, `TRIALS`, `WARMUP`,
`WORKLOADS` (whitespace-separated subset of the reference workloads),
`WARMUP_WORKLOADS` (`all` or a workload subset),
`SERVER_CPUS`, `LOADGEN_CPUS`, `SERVER_CPU_QUOTA`, `SERVER_MEMORY_MAX`,
`LOADGEN_CPU_QUOTA`, `LOADGEN_MEMORY_MAX`, `SERVER_WORKERS`, `OHA_WORKERS`,
`HYPER_ADDR`, `KELDSTONE_ADDR`, `FRAMEWORK_ADDR`, `FASTIFY_ADDR`,
`SERVER_RESOURCE_SAMPLE`, `KELDSTONE_BENCH_TIMEOUTS`,
`KELDSTONE_BENCH_MAX_CONNECTIONS`, `SERVERS`, `RESULTS_DIR`, `REQUEST_TIMEOUT`.
For an engine-only gate, use `SERVERS="hyper keldstone"`. For the M5 Node
adapter gate, use `SERVERS="adapter fastify"` and `WORKLOADS=json`; the
`bridge` server measures the rejected raw handoff without the public
TypeScript wrapper.

`SERVER_RESOURCE_SAMPLE=1` reads the server's `/proc` CPU and RSS before and
after each measured run, stores a `.resources.json` sidecar next to each oha
result, and adds a `CPU µs/req` column to the summary. When systemd scope
ceilings are active, it also records cgroup CPU usage/throttling and memory
counters. CPU is process-wide across server threads.

`WARMUP_WORKLOADS=all` is the recommended setting for the dedicated-host
protocol (it warms each selected route once before the measured sequence; the
legacy static-only behavior remains the default). Example:

```sh
WARMUP=5s WARMUP_WORKLOADS=all TRIALS=7 DURATION=5s \
  OHA=/path/to/oha SERVERS="framework keldstone hyper" \
  benchmarks/scripts/run-baselines.sh
```

For engine attribution runs, `KELDSTONE_BENCH_TIMEOUTS=relaxed` gives the engine
baseline one-hour header, body, idle, and write deadlines instead of its
production defaults; `KELDSTONE_BENCH_MAX_CONNECTIONS` overrides the connection
cap. These are benchmark-only diagnostic controls on
`keldstone-engine-baseline`, not production defaults. The minimal hyper baseline
does not expose equivalent timeout controls; record that limitation alongside
the results.

`SERVER_CPUS` and `LOADGEN_CPUS` use `taskset -c` CPU-list syntax. Worker
overrides set `TOKIO_WORKER_THREADS` for the Rust servers and
`--worker-threads` for oha. A recorded pinned protocol, for example:

```sh
OHA=/path/to/oha SERVERS="hyper keldstone" TRIALS=3 DURATION=5s WARMUP=5s \
  SERVER_CPUS=0-3 SERVER_WORKERS=4 LOADGEN_CPUS=4-13 OHA_WORKERS=8 \
  benchmarks/scripts/run-baselines.sh
```

The host used for the recorded development measurements had no privileged CPU
isolation or frequency controls, so pinned/warmed runs are still not a
substitute for a dedicated host. The pre-registered gate protocol and current
status are in [performance-protocol.md](performance-protocol.md).

## TLS/HTTP2 baselines

The TLS/HTTP2 protocol is separate from the H1 cleartext protocol:

```sh
OHA=/path/to/oha PROTOCOL=h2 \
  SERVERS="hyper-h2 keldstone-h2" \
  WARMUP=5s WARMUP_WORKLOADS=all TRIALS=7 DURATION=5s \
  SERVER_CPUS=0-3 SERVER_WORKERS=4 LOADGEN_CPUS=4-13 OHA_WORKERS=8 \
  benchmarks/scripts/run-tls-http2-baselines.sh
```

The default HTTP/2 shape is 8 connections times 8 parallel streams per
connection, using the `static`, `param`, `json`, `echo-1k`, and `echo-64k`
workloads. The typed-framework label `framework-h2` is a diagnostic contender.
The runner generates an ephemeral self-signed localhost certificate unless
`KELDSTONE_BENCH_TLS_CERT` and `KELDSTONE_BENCH_TLS_KEY` are both set, builds the
Rust HTTP/2 baselines with `--features tls-http2`, and records certificate
metadata and resource samples.

The Node TLS/HTTP2 follow-up uses the same runner:

```sh
# HTTPS HTTP/1.1 gate
PROTOCOL=tls SERVERS="adapter-tls fastify-tls" WORKLOADS=json \
  WARMUP=5s WARMUP_WORKLOADS=all TRIALS=7 DURATION=5s \
  benchmarks/scripts/run-tls-http2-baselines.sh

# Secure HTTP/2 gate
PROTOCOL=h2 SERVERS="adapter-h2 fastify-h2" WORKLOADS=json \
  WARMUP=5s WARMUP_WORKLOADS=all TRIALS=7 DURATION=5s \
  benchmarks/scripts/run-tls-http2-baselines.sh
```

The runner sets the adapter/Fastify transport modes and certificate paths.
Cleartext prior-knowledge h2c is functional coverage, not a performance gate.
The full pre-registered rules, worker placement, and gate criteria are in
[tls-http2-performance-protocol.md](tls-http2-performance-protocol.md). No
dedicated-host run has been recorded yet.

Run the Node adapter gate with:

```sh
OHA=/path/to/oha SERVERS="adapter fastify" TRIALS=3 DURATION=5s WARMUP=5s \
  benchmarks/scripts/run-baselines.sh
```

The recorded M5 reference run used the pinned protocol:

```sh
SERVER_CPUS=2 LOADGEN_CPUS=8-11 WORKLOADS=json TRIALS=5 DURATION=5s WARMUP=5s \
  OHA=/path/to/oha SERVERS="adapter fastify" \
  benchmarks/scripts/run-baselines.sh
```

To add explicit CPU and memory ceilings, set systemd resource-control values.
Each server and each `oha` invocation then runs in its own transient systemd
user scope (cgroup v2):

```sh
SERVER_CPU_QUOTA=100% SERVER_MEMORY_MAX=512M \
LOADGEN_CPU_QUOTA=400% LOADGEN_MEMORY_MAX=1G \
SERVER_CPUS=2 LOADGEN_CPUS=8-11 WORKLOADS=json TRIALS=7 DURATION=5s WARMUP=5s \
OHA=/path/to/oha SERVERS="adapter fastify" \
benchmarks/scripts/run-baselines.sh
```

`CPUQuota` follows systemd's percentage syntax and `MemoryMax` uses systemd
size syntax. Requires a running systemd user manager, `systemd-run`, and
cgroup v2. Affinity remains a separate control (`SERVER_CPUS` and
`LOADGEN_CPUS`); the ceilings cap CPU bandwidth and memory but do not reserve
CPUs from other host processes. The recorded M5 resource-capped recheck is in
[the resource-capped report](results/2026-12-26-m5-node-adapter-resource-capped.md).

Set `KELDSTONE_NODE_ASYNC_HANDLERS=0` to measure the synchronous handler path.
When using the raw `bridge` server, set `KELDSTONE_NODE_ASYNC_HANDOFF=1` to
return Promises instead of synchronous responses.

## Differential checks

After building the benchmark binaries, compare valid-traffic semantics between
hyper and the in-house engine:

```sh
cargo build --release -p keldstone-benchmarks
node benchmarks/scripts/differential.mjs
```

The script sends the same GET, HEAD, parameterized, fixed-body, and chunked
request cases to both servers and compares status, body, and representation
headers (`content-type`, `content-length`, `transfer-encoding`). Date and
connection-management headers are excluded on purpose. It fails if any case
differs.

## What the numbers mean

- This is a closed-loop load test: a fixed number of connections, each sending
  its next request when the previous response completes. Latency is affected by
  coordinated omission; no throughput claim is made for open-loop traffic at a
  fixed arrival rate.
- The server and the load generator run on the same host. They compete for CPU
  and memory bandwidth, so absolute requests/second are specific to that host
  and load. Comparisons are valid within a single run where both servers see
  the same conditions.
- A baseline recorded on a development machine is preliminary. Release gates
  should be recorded on a quiet or dedicated Linux host, with the metadata file
  kept alongside the report.
- The harness measures the complete HTTP request/response path. It does not
  separate parsing, routing, handler, and serialization costs; the allocation
  budget tests do that for the Rust engine.
- The H1 cleartext protocol has no compression, TLS, or HTTP/2; its baselines
  all use cleartext HTTP/1.1. TLS/HTTP2 uses the separate protocol and runner
  above.

The performance gates and fallback rules are defined in
[ADR 0004](../docs/adr/0004-performance-fallbacks.md). Recorded reports:

- [2026-12-25 M0 baselines](results/2026-12-25-m0-baselines.md)
- [2026-12-25 M1 engine gate](results/2026-12-25-m1-engine-gate.md)
- [2026-12-25 M4 Rust v1 gate](results/2026-12-25-m4-rust-v1-gate.md)
- [2026-12-25 M5 Node adapter gate](results/2026-12-25-m5-node-adapter-gate.md)
- [2026-12-26 M5 Node adapter, resource-capped recheck](results/2026-12-26-m5-node-adapter-resource-capped.md)
- [2026-12-26 performance Phase 0 readiness](results/2026-12-26-performance-phase0-readiness.md)
- [TLS/HTTP2 performance protocol](tls-http2-performance-protocol.md)
- [TLS/HTTP2 tooling readiness](results/2026-12-26-tls-http2-readiness.md)

## Release reporting

A release report is a curated Markdown file under `benchmarks/results/`, not
the raw output directory. It must include the host metadata from the relevant
protocol, the exact command and environment overrides, the Rust/Node/pnpm/oha
versions, paired-trial ratios, and links to the retained raw run. The H1
cleartext and TLS/HTTP2 reports use their separate pre-registered protocols.

Shared-host runs remain diagnostic. A release may include the report scaffold
and this procedure when a dedicated host is not yet available, but must mark
the performance gate as pending and must not publish throughput or p99 claims
from a shared development machine.
