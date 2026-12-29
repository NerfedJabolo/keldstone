# M1 engine gate: hyper 1.13.1 vs the in-house HTTP/1.1 engine

Date: 2026-12-25. This is the M1 viability gate for the in-house engine. It is
**inconclusive as a release parity gate** because the available host is a
shared laptop with a hybrid CPU and frequency scaling. The engine is retained
provisionally; the final parity gate remains an M4 requirement on a dedicated,
quiet Linux host.

## What was measured

The benchmark harness started the hyper 1.13.1 baseline and the Keldstone engine
baseline in alternating trial order. Each trial runs six workloads:
`static`, `static-close` (keep-alive disabled), `param`, `json`, `echo-1k`, and
`echo-64k`. Settings were 64 connections, 5 s per workload, three trials,
30 s per-request timeout, cleartext HTTP/1.1. Full metadata and raw oha JSON
are under `benchmarks/results/raw/2026-12-25-m1-engine-gate/`.

Before the gate, one bounded optimization pass changed two things:

1. The response `Date` is formatted through a per-worker, one-second cache
   instead of recomputing calendar fields for every response.
2. Each response write and flush is covered by one timeout future instead of
   two, and streaming chunk writes include their flush in the same timeout.

## Official run (unpinned, alternating servers)

| Server | Workload | Trials | Requests/sec | p50 ms | p99 ms | Success |
|---|---|---:|---:|---:|---:|---:|
| hyper | static | 3 | 247873 | 0.217 | 0.818 | 100.00% |
| hyper | static-close | 3 | 83297 | 0.673 | 2.140 | 100.00% |
| hyper | param | 3 | 251289 | 0.209 | 0.887 | 100.00% |
| hyper | json | 3 | 279774 | 0.192 | 0.728 | 100.00% |
| hyper | echo-1k | 3 | 224619 | 0.233 | 1.006 | 100.00% |
| hyper | echo-64k | 3 | 49250 | 1.111 | 4.122 | 100.00% |
| keldstone | static | 3 | 201393 | 0.270 | 0.991 | 100.00% |
| keldstone | static-close | 3 | 60027 | 0.916 | 3.133 | 100.00% |
| keldstone | param | 3 | 215858 | 0.249 | 0.946 | 100.00% |
| keldstone | json | 3 | 271937 | 0.199 | 0.726 | 100.00% |
| keldstone | echo-1k | 3 | 252604 | 0.214 | 0.816 | 100.00% |
| keldstone | echo-64k | 3 | 59294 | 0.928 | 3.512 | 100.00% |

The run is not a reliable parity decision. On the same host, hyper's own
`static` result is lower than hyper's own `json` result despite the static
handler doing less work, and the spread across trials is larger than the
differences between some servers. The server and load generator also share
the hybrid CPU, so scheduler placement, boost residency, and power limits move
results by tens of percent.

## Pinned, warmed static probes

Two exploratory configurations fixed CPU affinity and used a 3 s static
warmup. These probes cover only static GET, and the second probe had its first
server block overwritten by a reused output filename, so only its retained
second blocks are used. They are diagnostic, not a substitute for a controlled
gate.

- **Server on CPUs 0-5, load generator on 6-13, 4 Tokio workers.**
  Hyper's steady trials were roughly 384k-401k requests/sec (an initial
  boosted pair was 596k and 497k); Keldstone was 360k-379k across all six
  trials. This configuration suggests a possible ~5-6% static deficit.
- **Server on CPUs 0-3, load generator on 4-13, 4 Tokio workers.**
  The retained hyper trials were 270k, 270k, and 349k requests/sec; the
  retained Keldstone trials were 345k, 348k, and 334k. This configuration shows
  approximate parity, with hyper varying much more across trials.

Pinning changed the ordering, which means the laptop cannot establish the
parity gate. It does show the engine is close to the hyper reference and is
not an order-of-magnitude mistake. The `json` and echo workloads in the
official run were at parity or ahead; `static`, `static-close`, and `param`
were behind in that run but not stable enough to treat as a confirmed miss.

## Decision

No reliable gate miss was established after the bounded optimization pass, so
the fallback-to-hyper procedure is **not invoked now**. The in-house engine is
retained for M2 and the next milestones. This is not a claim that parity has
been achieved.

Before the Rust v1 release (M4), the gate must be re-run on a dedicated or
quiet Linux host with a pre-registered pinned protocol and longer warmup. If
that run shows a real miss, ADR 0004's fallback applies and hyper replaces the
engine behind the seam. Further engine tuning is not open-ended in the
meantime.

## Reproduce

Official run:

```sh
OHA=/path/to/oha SERVERS="hyper keldstone" TRIALS=3 DURATION=5s \
  benchmarks/scripts/run-baselines.sh
```

Both pinned probes used `taskset -c <server-set>` around
`TOKIO_WORKER_THREADS=4 target/release/<server>` and
`taskset -c <loadgen-set> oha --worker-threads <n> --no-tui -z 5s -c 64` with
a 3 s static warmup. Their raw oha files are under
`benchmarks/results/raw/engine-pinned-probe/` and
`benchmarks/results/raw/engine-pinned-probe-pcores/` (both gitignored).

