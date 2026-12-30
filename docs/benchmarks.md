# Benchmarks and release performance reports

Keldstone's benchmark harness lives under [`benchmarks/`](../benchmarks/README.md).
It is a closed-loop, same-host comparison harness with fixed workloads and
pre-registered protocols. It exists to make performance gates reproducible;
it is not a source of marketing numbers.

## What can be measured

- HTTP/1.1 cleartext: hyper baseline, Keldstone engine baseline, and typed
  Keldstone framework baseline, using the
  [H1 performance protocol](../benchmarks/performance-protocol.md).
- TLS + HTTP/2: the separate
  [TLS/HTTP2 protocol](../benchmarks/tls-http2-performance-protocol.md).
- Node adapter comparison against Fastify, using the Node gate described in
  the benchmark README.

The harness uses the same response bytes, workload order, warmups, paired
trials, and environment overrides across contenders. Raw output and curated
reports are kept under `benchmarks/results/`; raw directories are gitignored.

## Publishing a report

Run the appropriate protocol on a quiet or dedicated Linux host with the
host/CPU isolation and tool versions recorded before the run. A release report
belongs in `benchmarks/results/` and must include:

- host, kernel, CPU topology, isolation, worker counts, and load before/after;
- exact commands and environment overrides;
- Rust, Node, pnpm, oha, and baseline dependency versions;
- per-workload medians, paired-trial ratios, and p99/cpu/RSS evidence where the
  protocol requires it;
- links to the retained raw run and any deviations from the protocol.

The detailed requirements live in the
[benchmark README](../benchmarks/README.md#release-reporting), the
[H1 protocol](../benchmarks/performance-protocol.md), and the
[TLS/HTTP2 protocol](../benchmarks/tls-http2-performance-protocol.md).

## Shared-host results

Shared-host and resource-capped runs are diagnostic only. They may be useful
while developing, but no throughput or p99 claim is made from them. If a
dedicated host is not available for a release, record the gate as pending and
publish the harness/procedure without converting preliminary numbers into a
release claim.
