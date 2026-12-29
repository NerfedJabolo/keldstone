# Performance protocol (Phase 0 pre-registration)

- Registered: 2026-12-26
- Authority: [ADR 0004](../docs/adr/0004-performance-fallbacks.md)
- Status: protocol registered; dedicated-host execution pending
- No production server code has been changed under this protocol.
- TLS/HTTP2 has a separate [pre-registered protocol](tls-http2-performance-protocol.md);
  this document remains the H1 cleartext protocol.

## Purpose

This record fixes the gate protocol, measurement rules, and authorized
optimization budget before engine or adapter code is changed. A shared-host
result is diagnostic only. Performance claims and Phase 1 optimization require
the dedicated-host gate described here.

## Host requirement

The gate must run on a dedicated Linux host, or a host with CPU-isolated cores
allocated exclusively to the benchmark. Shared-host runs, cgroup ceilings, and
CPU affinity alone are insufficient for a gate decision.

Fill these fields when a host is selected; changing host inputs after seeing
results invalidates the run:

```text
host:
kernel / OS:
CPU model / logical CPUs:
isolation mechanism and allocated CPU sets:
server CPU set:
load-generator CPU set:
worker counts: server=, oha=
resource ceilings, if any:
load average before / after:
rustc / node / pnpm / oha versions:
hyper / Fastify versions:
```

## Gate protocols

### Rust HTTP engine (primary gate)

- Contenders: `SERVERS="hyper keldstone"`.
- Workloads: all six reference workloads (`static`, `static-close`, `param`,
  `json`, `echo-1k`, `echo-64k`).
- Trials: 7 paired trials, 5 s duration, 64 connections, per-workload 5 s
  warmup at the start of each trial (`WARMUP_WORKLOADS=all`).
- Resource accounting: `SERVER_RESOURCE_SAMPLE=1` for CPU/RSS samples;
  cgroup ceilings and counters when used.
- Runtime: same Tokio worker count for both servers; same CPU placement and
  resource controls. Publish:
  - a 4-worker throughput/p99 row as the primary gate;
  - a 1-worker CPU-cost row as supporting evidence.
- Gate rule, per workload:
  - contender median requests/sec >= hyper median requests/sec;
  - contender median p99 <= hyper median p99;
  - both are evaluated on the same run and reported with paired-trial ratios.
- A **miss is actionable** only when it reproduces in a second independent run
  under the same protocol. A single noisy run does not trigger Phase 1 or a
  fallback decision.
- The [M1 engine gate](results/2026-12-25-m1-engine-gate.md) and
  [M4 Rust v1 gate](results/2026-12-25-m4-rust-v1-gate.md)
  remain uncertified until this run is complete.

### Typed Rust framework (diagnostic, adoption decision pending)

- Server: `SERVERS="framework hyper keldstone"` (the framework baseline is
  `keldstone-baseline`).
- Same protocol, worker counts, and placement as the engine gate.
- The framework baseline uses typed routing/context for static, JSON, and
  parameterized routes; the echo route is raw because the workload sends
  `application/octet-stream`, so its request snapshot copy is part of that
  baseline's cost.
- This is a diagnostic measurement of framework overhead in this protocol.
  After reviewing it, either adopt a framework hyper-parity gate explicitly or
  keep it diagnostic; do not infer framework performance from the raw-engine
  gate.

### Node adapter

- Primary JSON gate: `SERVERS="adapter fastify" WORKLOADS="json"`, same
  paired-trial, warmup, and CPU-placement rules; the server is a single Node
  process. Use 5 s duration and 64 connections.
- All six Node workloads are measured as a diagnostic under the same host and
  pinning conditions.
- The adapter must at least match Fastify's median throughput and p99 on the
  JSON gate before any new adapter performance claim. The current recorded
  result is parity; see the
  [resource-capped recheck](results/2026-12-26-m5-node-adapter-resource-capped.md).

## Engine attribution matrix

These are diagnostic configurations, not the gate result. Run them only after
the default gate if the engine shows a reproducible miss:

1. Keldstone production defaults vs hyper.
2. `KELDSTONE_BENCH_TIMEOUTS=relaxed` vs hyper (header/body/idle/write deadlines
   relaxed to one hour; connection drain and shutdown grace unchanged).
3. `KELDSTONE_BENCH_MAX_CONNECTIONS` high vs hyper.
4. Both relaxations vs hyper.

Hyper 1.13 does not expose equivalent Keldstone timeout controls. Record that
limitation; do not treat relaxed runs as the production gate.

## Authorized engine optimization pass

Only after a reproducible miss. The pass is bounded to profiling plus **at most
three production-code experiments** selected from E1-E3; E4 may substitute one
experiment if profiling assigns at least 5% of failing-workload server CPU to
parser/path handling. E5 is diagnostic and does not consume the production
budget unless it discovers a hidden gate-relevant allocation or copy.

- **E1 — connection deadline machinery:** reuse deadline/timer state per
  connection phase instead of creating a fresh Tokio timeout future for every
  read/request; preserve all timeout responses and semantics.
- **E2 — accept/connection-churn path:** try faster permit acquisition, reduce
  per-accept reaping work, and profile the closing-response linger; preserve
  connection limits, graceful shutdown, and close-drain protection.
- **E3 — response write/header path:** profile write/flush and header encoding;
  evaluate a plain-TCP write path and/or coalescing small fixed bodies into the
  response head; preserve generic stream/TLS readiness, framing, and timeouts.
- **E4 — parser/path scanning:** only with a profiler-directed, high-risk
  microbenchmark exercise; rerun conformance and fuzz campaigns.
- **E5 — raw-engine allocation/copy audit:** verify static/param/JSON/echo paths
  with a counting allocator; the typed static-GET one-allocation budget remains
  mandatory.

Rules:

- Profile before editing; do not optimize a path without evidence it matters.
- Revert any experiment that does not show a reproducible target-workload
  improvement or that worsens p99.
- After the final allowed experiment, rerun the full gate.
- If the gate still misses, invoke ADR 0004: replace the in-house engine with
  hyper behind the engine seam and reset baselines/gates. Further in-house
  tuning stops.
- If the gate passes earlier, stop. A separate "beat hyper by X%" objective
  would need its own pre-registered target and budget.

## Node adapter optimization pass

Not authorized while the controlled gate shows parity. If a confirmed miss is
reproduced on the dedicated host, one bounded pass may test the following on
the existing Node-native adapter:

- reduce remaining per-request allocations/GC and timeout bookkeeping;
- make empty params/query creation lazy in all routes;
- tune Node HTTP server settings without changing behavior;
- reduce Promise/microtask overhead for immediately resolving handlers while
  preserving sync and async API semantics.

Preserve the TypeScript API and all adapter tests. If the pass still misses,
adapt the Node-native foundation or defer under ADR 0004; do not revive the
rejected N-API bridge without new evidence and an ADR.

## Prohibited changes during a pass

- Do not remove or disable required timeouts, connection limits, close-drain
  protection, conformance behavior, or security checks to make a benchmark
  faster.
- Do not change workloads, baseline configuration, server labels, or pass
  criteria after seeing results. Re-register instead.
- Do not use shared-host results for a fallback or performance claim.
- Do not add TLS/HTTP/2 work to this protocol; see the separate
  [TLS/HTTP2 protocol](tls-http2-performance-protocol.md).

## Phase 0 tooling available

The harness now supports:

- per-workload warmup via `WARMUP_WORKLOADS`;
- paired-trial throughput ratios in the summary;
- optional per-server resource sampling via `SERVER_RESOURCE_SAMPLE=1`,
  producing `.resources.json` sidecars and a `CPU µs/req` summary column;
- typed-framework baseline (`framework` server label);
- engine attribution controls `KELDSTONE_BENCH_TIMEOUTS` and
  `KELDSTONE_BENCH_MAX_CONNECTIONS`;
- optional systemd user-scope CPU/memory ceilings and their metadata.

## Run records

No dedicated-host run has been recorded yet. Shared-host smoke runs validate
the tooling only and are not baseline results. See the
[Phase 0 readiness record](results/2026-12-26-performance-phase0-readiness.md)
for what has been implemented and smoke-tested.
