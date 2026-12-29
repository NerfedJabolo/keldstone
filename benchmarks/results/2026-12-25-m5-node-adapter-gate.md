# M5 Node adapter gate report

- Date: 2026-12-25
- Code under test: `master` at `aa6f767` plus the dirty M5 working tree
- Gate: Node adapter must match or beat Fastify on the reference JSON workload
  before shipping ([ADR 0004](../../docs/adr/0004-performance-fallbacks.md),
  [ADR 0005](../../docs/adr/0005-node-adapter.md)).
- Outcome: the **Node-native fallback passed the final five-trial reference
  JSON gate** (82,607 req/s with 1.509 ms p99 versus Fastify's 69,950 req/s
  with 1.749 ms p99). The N-API bridge did not meet the gate; the fallback
  policy was invoked. This is a within-run result on a shared development
  host, not a dedicated-host performance certification; earlier runs and
  their variance are recorded below. A follow-up seven-trial run with explicit
  CPU/memory ceilings found **parity** rather than an 18% advantage: 71,832
  vs 70,149 req/s, paired median ratio 100.3% (range 84.6%-112.0%). See the
  [resource-capped recheck](2026-12-26-m5-node-adapter-resource-capped.md);
  the 18% margin above is host-run variance.

## Final gate result

| Server | Workload | Trials | Requests/sec | p50 ms | p99 ms | Success | Bytes/resp |
|---|---|---:|---:|---:|---:|---:|---:|
| fastify | json | 5 | 69,950 | 0.832 | 1.749 | 100.00% | 35 |
| adapter (Node-native) | json | 5 | 82,607 | 0.716 | 1.509 | 100.00% | 35 |

Protocol:

```sh
SERVER_CPUS=2 LOADGEN_CPUS=8-11 WORKLOADS=json TRIALS=5 DURATION=5s WARMUP=5s \
  OHA=/home/sten/.local/bin/oha SERVERS="adapter fastify" \
  benchmarks/scripts/run-baselines.sh
```

- Both servers used asynchronous handlers, matching the Fastify baseline
  style.
- Server and load generator were pinned to different CPU sets. The reference
  CPU here (`cpu2`, 4.3 GHz P-core) and load-generator CPUs (`8-11`, 3.6 GHz
  E-cores) were the same for both servers.
- The host was shared and loaded (`loadavg_start` 2.64, `loadavg_end` 3.86),
  with no frequency isolation. Fastify's own throughput in this run
  (69,950 req/s) was below its earlier recordings (roughly 84k-99k req/s), so
  the 18% margin must not be read as a general performance claim. The gate
  criterion is met inside this recorded run; it is not a certification on a
  quiet host.
- Raw artifacts are under
  `benchmarks/results/raw/2026-12-25-m5-json-node-native-writehead`.

## Environment

| Item | Value |
|---|---|
| Host | Linux 7.0.0-44-generic x86_64 |
| CPU | Intel(R) Core(TM) Ultra 5 125U, 14 logical CPUs |
| Rust | rustc 1.100.0 (0ef1bc386 2026-11-09) |
| Node.js | v26.13.1 locally; package requires Node >=20, CI covers Node 22 and 24 |
| pnpm | 11.28.5 |
| oha | 1.17.0 |
| Fastify | 5.12.10 |
| Git | `aa6f767` plus dirty M5 working tree |

The lockfile and baseline scripts pin the measured servers and workloads. The
load generator and server ran on the same host and competed for CPU and memory
bandwidth.

## Bridge spike (before the public TypeScript wrapper)

These one-trial probes used the raw N-API binding with prebuilt response
objects, 64 connections, 2 s duration, 2 s warmup, and no public TypeScript
wrapper. They measured two handoff styles before the full adapter was built.

| Workload | Sync handoff adapter | Fastify in that run | Async completion adapter | Fastify in that run |
|---|---:|---:|---:|---:|
| static | 146,808 | 85,115 | 148,358 | 90,333 |
| static-close | 108,638 | 30,904 | 92,337 | 32,142 |
| param | 120,780 | 95,856 | 86,677 | 95,438 |
| json | 100,977 | 92,002 | 85,843 | 93,656 |
| echo-1k | 77,907 | 63,119 | 73,433 | 64,249 |
| echo-64k | 31,510 | 17,781 | 30,986 | 16,738 |

The synchronous raw handoff beat Fastify on JSON; the asynchronous completion
handoff did not. The raw bridge was never the shipping adapter; it isolated
the handoff cost for the bridge spike.

## Formal adapter gates before fallback

The public adapter's initial full-suite gate used asynchronous handlers and the
synchronous direct-return plus explicit `complete` handoff. It was unpinned,
5 s duration, 5 s warmup, 3 trials, 64 connections:

| Server | Workload | Trials | Requests/sec | p50 ms | p99 ms | Success | Bytes/resp |
|---|---|---:|---:|---:|---:|---:|---:|
| fastify | static | 3 | 89,461 | 0.667 | 1.425 | 100.00% | 19 |
| fastify | static-close | 3 | 29,607 | 1.968 | 5.762 | 100.00% | 19 |
| fastify | param | 3 | 93,994 | 0.650 | 1.342 | 100.00% | 11 |
| fastify | json | 3 | 88,420 | 0.690 | 1.376 | 100.00% | 35 |
| fastify | echo-1k | 3 | 60,061 | 1.024 | 1.902 | 100.00% | 1024 |
| fastify | echo-64k | 3 | 17,282 | 3.157 | 6.861 | 100.00% | 65536 |
| adapter (bridge) | static | 3 | 89,405 | 0.624 | 1.110 | 100.00% | 19 |
| adapter (bridge) | static-close | 3 | 51,642 | 1.243 | 2.602 | 100.00% | 19 |
| adapter (bridge) | param | 3 | 69,986 | 0.748 | 2.075 | 100.00% | 11 |
| adapter (bridge) | json | 3 | 77,333 | 0.847 | 1.667 | 100.00% | 35 |
| adapter (bridge) | echo-1k | 3 | 63,922 | 0.836 | 4.044 | 100.00% | 1024 |
| adapter (bridge) | echo-64k | 3 | 25,176 | 2.216 | 8.264 | 100.00% | 65536 |

The reference JSON row failed (77,333 vs 88,420 req/s; p99 1.667 vs 1.376 ms).
Follow-up focused JSON runs were:

| Attempt | Trials | Adapter req/s | Fastify req/s | Adapter p99 | Fastify p99 |
|---|---:|---:|---:|---:|---:|
| Direct return + `complete` | 3 | 73,113 | 90,865 | 1.446 ms | 1.345 ms |
| Synchronous handler fast path | 3 | 82,742 | 85,778 | 1.095 ms | 1.567 ms |
| Promise return (bounded bridge redesign) | 3 | 67,909 | 89,964 | 5.939 ms | 1.362 ms |

The synchronous handler path closed most of the gap but was still behind on
throughput, and it does not represent the default asynchronous handler style.
The one bounded bridge redesign (returning Promises through the TSFN and
awaiting them in Rust instead of calling `complete`) was slower and had a much
worse tail. Per ADR 0004, the N-API bridge was rejected and the adapter moved
to the Node-native fallback.

## Node-native fallback and optimization

The fallback uses `node:http`, a TypeScript router and decoder that mirror the
Rust router, and the existing TypeScript validation/response boundary. It
removes the need for the N-API addon and prebuilt platform packages.

The first Node-native focused gate (unpinned, 3 trials, load 0.56 at start)
recorded the adapter at 77,897 req/s/p99 1.692 ms versus Fastify at
86,232 req/s/p99 1.474 ms. Diagnostic GC tracing showed that eager per-request
disconnect listeners, context closures, and response-building work produced
47 GC events (approximately 166 MB RSS) in a 5 s pinned diagnostic versus one
GC event for Fastify. The fix was to:

- attach client-disconnect listeners only when a handler first reads
  `ctx.signal`;
- use a prototype-based context so lazy `headers`, `params`, `query`, and
  `signal` accesses do not allocate per-request closures;
- precompute lower-case response header groups and `Content-Length` so the
  response path calls `writeHead` once;
- keep the synchronous, bodyless, schema-free path out of the generic async
  pipeline.

The diagnostic then showed four GC events (down from 47) and moved a pinned
manual probe to parity. The decision-relevant gate history is:

| Run | Pinning | Trials | Adapter req/s | Fastify req/s | Adapter p99 | Fastify p99 | Loadavg start |
|---|---|---:|---:|---:|---:|---:|---:|
| Node-native, first implementation | unpinned | 3 | 77,897 | 86,232 | 1.692 ms | 1.474 ms | 0.56 |
| Node-native, eager-listener regression | unpinned | 3 | 50,419 | 68,440 | 5.702 ms | 1.885 ms | 1.84 |
| Lazy signal listeners | `2` / `8-11` | 3 | 94,486 | 95,930 | 1.283 ms | 1.263 ms | 1.13 |
| Bodyless fast path | `2` / `8-11` | 3 | 92,923 | 95,543 | 1.337 ms | 1.266 ms | 2.10 |
| Precomputed header groups | `2` / `8-11` | 3 | 92,244 | 98,041 | 1.355 ms | 1.247 ms | 1.32 |
| Precomputed header groups, five trials | `2` / `8-11` | 5 | 94,453 | 96,343 | 1.320 ms | 1.256 ms | 1.37 |
| Final precomputed write headers | `2` / `8-11` | 5 | **82,607** | **69,950** | **1.509 ms** | **1.749 ms** | 2.64 |

All rows except the first two used the pinned protocol described above. The
host load varied substantially between runs; the first unpinned run and the
final pinned run used different CPU sets. The final row is the gate result
recorded for this report. Earlier rows are retained to show the variance and
the optimization path rather than to claim a general speed advantage.

## Verification

- `pnpm --filter keldstone-node test` passes eight tests covering routing
  priority/backtracking/method rules, validation, helpers, malformed JSON,
  sanitized errors, timeout abort, in-flight saturation, and client-disconnect
  abort.
- CI `node-adapter` runs the suite on Node 22 and 24 without a Rust toolchain.
- The complete benchmark record is in
  `benchmarks/results/raw/2026-12-25-m5-json-node-native-writehead`.
- See [ADR 0010](../../docs/adr/0010-node-adapter-node-native-fallback.md) for
  the fallback decision, what changed, and what was preserved.
- See the
  [resource-capped recheck](2026-12-26-m5-node-adapter-resource-capped.md)
  for the seven-trial bounds and paired-trial analysis.

## Decision

Ship the Node-native adapter behind the same `keldstone-node` TypeScript API.
Do not ship the N-API bridge or its prebuilt native platform packages. The
reference JSON gate is met at parity under the resource-capped recheck; the
shared host and wide paired variance mean this remains a host-specific result
rather than a dedicated-host performance claim. Re-run the pinned protocol on
a quiet dedicated host before publishing any absolute throughput or latency
claim.
