# Benchmarks

The benchmark harness exists to make performance gates reproducible, not to
produce marketing numbers. Every server measured by this harness answers the
same workload bytes for the same request, under the same host and load
configuration.

## Reference servers

- `target/release/hyper-baseline` (`benchmarks/src/bin/hyper_baseline.rs`):
  a minimal hyper 1.x HTTP/1.1 server with no framework layer. This is the
  primary engine baseline.
- `target/release/rustify-engine-baseline`
  (`benchmarks/src/bin/rustify_engine_baseline.rs`): the in-house engine over
  the raw `Service` seam, with the same fixture routes and no framework router
  or typed context.
- `benchmarks/node/fastify_baseline.mjs`: an idiomatic Fastify 5 server. This
  is the baseline for the future Node adapter.

All three expose:

| Method | Path | Response |
|---|---|---|
| GET | `/static` | `hello from rustify\n`, `text/plain; charset=utf-8` |
| GET | `/json` | `{"message":"hello","items":[1,2,3]}`, `application/json` |
| GET | `/users/42` | parameterized JSON route |
| POST | `/echo` | request body echoed as `application/octet-stream` |

The hyper baseline uses one Tokio task per connection, hyper's HTTP/1.1 server
with keep-alive, and hand-written route matching. It does not set a body limit.
The Rustify engine baseline uses default `ServerConfig` limits, timeouts, and
one task per connection over the in-house parser/writer; it performs the same
hand-written route matching and copies echoed bodies because raw responses are
owned.
Fastify uses its default HTTP/1.1 server, a `*` content-type parser for raw
echo bodies, and a 16 MiB body limit. Differences in framework defaults are
part of what the baselines represent; the configuration is recorded so the
same baselines are used for every comparison.

## Running

Prerequisites:

- Rust toolchain from `rust-toolchain.toml`
- Node.js and pnpm (the workspace lockfile pins Fastify)
- [oha](https://github.com/hatoo/oha) 1.x, for example `cargo install oha --locked`

If `oha` is not on `PATH`, set `OHA=/path/to/oha`.

```sh
OHA=/path/to/oha TRIALS=3 DURATION=5s \
  benchmarks/scripts/run-baselines.sh
```

The script:

1. Builds the hyper and Rustify engine baselines in release mode.
2. Installs the Fastify baseline from the frozen pnpm lockfile when Fastify is
   selected.
3. Runs trials with servers interleaved: only one server is resident at a time,
   but the order rotates every trial so time-varying background load does not
   always favor the same server.
4. Optionally runs an untimed static-GET warmup before the measured workloads
   when `WARMUP` is set; the default leaves the measured sequence unchanged.
   The summarized tables use the median of the trials.
5. Saves raw oha JSON, server logs, payloads, environment metadata, and a
   markdown summary under `benchmarks/results/raw/<timestamp>-baselines/`.
   That directory is gitignored; curated reports live directly in
   `benchmarks/results/`.

Defaults: 5 s per trial, 64 connections, 3 trials, 30 s per-request timeout.
Workloads run in this order: `static`, `static-close` (keep-alive disabled),
`param`, `json`, `echo-1k`, `echo-64k`. By default the selected servers are
`hyper rustify fastify`.

Useful environment overrides: `DURATION`, `CONNECTIONS`, `TRIALS`, `WARMUP`,
`SERVER_CPUS`, `LOADGEN_CPUS`, `SERVER_WORKERS`, `OHA_WORKERS`, `HYPER_ADDR`,
`RUSTIFY_ADDR`, `FASTIFY_ADDR`, `SERVERS`, `RESULTS_DIR`, `REQUEST_TIMEOUT`.
For an engine-only gate, use `SERVERS="hyper rustify"`.

`SERVER_CPUS` and `LOADGEN_CPUS` use `taskset -c` CPU-list syntax. Worker
overrides set `TOKIO_WORKER_THREADS` for the Rust servers and
`--worker-threads` for oha. A recorded pinned protocol, for example:

```sh
OHA=/path/to/oha SERVERS="hyper rustify" TRIALS=3 DURATION=5s WARMUP=5s \
  SERVER_CPUS=0-3 SERVER_WORKERS=4 LOADGEN_CPUS=4-13 OHA_WORKERS=8 \
  benchmarks/scripts/run-baselines.sh
```

The host used for the recorded development measurements had no privileged CPU
isolation or frequency controls, so pinned/warmed runs are still not a
substitute for a dedicated host.

## Differential checks

After building the benchmark binaries, compare valid-traffic semantics between
hyper and the in-house engine:

```sh
cargo build --release -p rustify-benchmarks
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
- No compression, TLS, or HTTP/2 is involved. All traffic is cleartext
  HTTP/1.1.

The performance gates and fallback rules are defined in
[ADR 0004](../docs/adr/0004-performance-fallbacks.md). Recorded reports:

- [2026-12-25 M0 baselines](results/2026-12-25-m0-baselines.md)
- [2026-12-25 M1 engine gate](results/2026-12-25-m1-engine-gate.md)
- [2026-12-25 M4 Rust v1 gate](results/2026-12-25-m4-rust-v1-gate.md)
