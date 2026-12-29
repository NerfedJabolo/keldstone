# M0 baselines: hyper 1.13.1 and Fastify 5.12.10

Date: 2026-12-25 (UTC). These are **preliminary development-host numbers**, not
release gates. The host was shared with unrelated workloads while the run was in
progress, so the absolute throughput values are lower and noisier than a quiet
host would produce. The recorded hyper static trials ranged from 165k to 204k
requests/sec (median 188k), which is a visible example of that variance. The
script records `loadavg_start` and `loadavg_end` from the next run onward; this
first run's environment metadata is preserved under
`benchmarks/results/raw/2026-12-25-m0-baselines/metadata.txt`.

The purpose of this run is to establish the comparison harness and a first
reference point, not to make a claim about Keldstone (which has no server yet).

## Environment

| Item | Value |
|---|---|
| Host | Linux 7.0.0-44-generic x86_64 |
| CPU | Intel Core Ultra 5 125U, 14 logical CPUs |
| Rust | rustc 1.100.0 |
| Node.js | v26.13.1 |
| pnpm | 11.28.5 |
| oha | 1.17.0 |
| hyper | 1.13.1 |
| Fastify | 5.12.10 |
| Connections | 64 |
| Duration | 5 s per trial |
| Trials | 3, median reported |
| Per-request timeout | 30 s |
| Transport | Cleartext HTTP/1.1 |

The load generator and server ran on the same host. `oha` used its default
worker-thread count (12); hyper ran on a Tokio multi-thread runtime. Fastify ran
with its logger disabled and its default HTTP/1.1 server. Workloads and response
bytes are defined in [benchmarks/README.md](../../benchmarks/README.md).

## Results

| Server | Workload | Trials | Requests/sec | p50 ms | p99 ms | Success | Bytes/resp |
|---|---|---:|---:|---:|---:|---:|---:|
| hyper | static | 3 | 188355 | 0.292 | 1.065 | 100.00% | 19 |
| hyper | static-close | 3 | 49290 | 1.189 | 3.220 | 100.00% | 19 |
| hyper | param | 3 | 160703 | 0.349 | 1.176 | 100.00% | 11 |
| hyper | json | 3 | 178279 | 0.312 | 1.089 | 100.00% | 35 |
| hyper | echo-1k | 3 | 154961 | 0.353 | 1.334 | 100.00% | 1024 |
| hyper | echo-64k | 3 | 42139 | 1.312 | 4.535 | 100.00% | 65536 |
| fastify | static | 3 | 56588 | 0.946 | 2.359 | 100.00% | 19 |
| fastify | static-close | 3 | 22829 | 2.536 | 7.006 | 100.00% | 19 |
| fastify | param | 3 | 65906 | 0.849 | 2.037 | 100.00% | 11 |
| fastify | json | 3 | 63030 | 0.932 | 2.173 | 100.00% | 35 |
| fastify | echo-1k | 3 | 40267 | 1.350 | 3.993 | 100.00% | 1024 |
| fastify | echo-64k | 3 | 11851 | 4.363 | 11.403 | 100.00% | 65536 |

All requests succeeded in every trial. The static-close workload disables
keep-alive and pays connection setup per request for both servers.

## How this is used

- These numbers define the initial reference point for the in-house engine's
  parity gate. The gate run must use the same harness and a quiet or dedicated
  host, and must be re-run alongside the Keldstone engine so both sides see the
  same conditions.
- The Fastify row is the first reference point for the Node adapter's parity
  gate. The Node adapter does not exist yet.
- No result here should be compared with numbers from another machine, another
  oha version, or a different connection count.

Reproduce with:

```sh
OHA=/path/to/oha TRIALS=3 DURATION=5s \
  benchmarks/scripts/run-baselines.sh
```

Raw JSON, logs, payloads, and the run metadata for this report are under
`benchmarks/results/raw/2026-12-25-m0-baselines/` (gitignored). The summary was
produced by `benchmarks/scripts/summarize.mjs`.

