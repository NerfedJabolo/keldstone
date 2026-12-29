# Performance Phase 0 readiness

- Date: 2026-12-26
- Status: Phase 0 tooling implemented and smoke-tested; dedicated-host gate
  pending
- Production server/engine code changed: none
- Optimization or fallback decision made: none

## Completed

- Added the typed-framework baseline
  (`keldstone-baseline`) with the reference static, JSON, and
  parameterized routes plus a raw echo route for exact octet-stream bytes.
- Extended the benchmark harness with optional per-workload warmup
  (`WARMUP_WORKLOADS`), including `all` expansion.
- Added paired-trial throughput ratios (median, mean, minimum, maximum) to the
  summary for keldstone/hyper, framework/hyper, framework/keldstone, and
  adapter/fastify.
- Added optional per-server resource sampling via `SERVER_RESOURCE_SAMPLE=1`:
  `/proc` CPU ticks and RSS/high-water mark, cgroup CPU usage/throttling and
  memory values when scopes are active, written to `.resources.json` sidecars.
  The summary shows CPU microseconds per request when these samples exist.
- Added benchmark-only attribution controls to the raw engine baseline:
  `KELDSTONE_BENCH_TIMEOUTS=relaxed` and `KELDSTONE_BENCH_MAX_CONNECTIONS`.
- Pre-registered the dedicated-host protocol, gate rules, and bounded
  optimization budget in [performance-protocol.md](../performance-protocol.md).

## Smoke verification on the shared development host

These runs validate the tooling only. They use the shared laptop, short
durations, and are not performance results or gate evidence.

- Framework baseline with `WARMUP_WORKLOADS=all` and resource sampling:
  static, JSON, parameterized, and 1 KiB echo workloads completed at 100%
  success. The summary included per-workload warmup logs and CPU µs/request;
  `.resources.json` sidecars were produced.
- Hyper versus the raw engine with CPU/memory scope ceilings, resource
  sampling, paired summary, and the relaxed-timeout/high-connection attribution
  settings: both servers completed at 100% success. The paired summary was
  emitted, `/proc` CPU ticks were recorded, and the server scope's cgroup CPU
  usage and memory fields were populated. The server log confirmed the one-hour
  relaxation and the overridden connection cap reached the engine.
- The default non-ceilinged path still runs with empty optional settings.

## Not yet done

The dedicated or CPU-isolated host required by ADR 0004 is not available in
this environment. Consequently:

- no dedicated-host baseline or gate report exists yet;
- the host-specific fields in the protocol have not been filled;
- no Phase 1 engine optimization has started;
- no Node adapter optimization has started;
- no optimization or fallback decision has been made.

The next step is to run the pre-registered protocol on a dedicated host,
starting with the raw engine and typed-framework comparisons, followed by the
Node JSON gate and full-suite diagnostic.
