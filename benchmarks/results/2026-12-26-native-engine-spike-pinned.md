# Native-engine transport spike — pinned reference JSON gate

Date: 2026-12-26
Code: `a9adc4a` with the current native release addon built by
`benchmarks/node/build-native-engine-addon.mjs`
Node: v26.13.1
Load generator: oha 1.17.0
Workload: `GET /json` (`{"message":"hello","items":[1,2,3]}`)
Connections: 64
Duration: 2 seconds per trial
Warmup: servers started and allowed to settle before the first trial
Trials: 5, interleaved across servers
Handlers: asynchronous reference handlers
Host: shared development host; load average varied (1-minute load was 4.7
after the run)

Servers were pinned to CPU 2; the load generator was pinned to CPUs 8-11:

- `benchmarks/node/keldstone_native_engine_baseline.mjs` with the release
  `keldstone-node-native` addon
- `benchmarks/node/keldstone_adapter_baseline.mjs` (Node-native runtime)
- `benchmarks/node/fastify_baseline.mjs` (Fastify 5)

## Results

| Server | Trials (req/s) | Median req/s | Median p50 | Median p99 |
| --- | --- | ---: | ---: | ---: |
| Native-engine prototype | 24,193 / 27,013 / 27,261 / 34,533 / 34,901 | 27,261 | 2.07 ms | 8.80 ms |
| Node-native adapter | 44,769 / 54,301 / 72,660 / 73,979 / 75,083 | 72,660 | 0.82 ms | 2.51 ms |
| Fastify baseline | 49,538 / 60,401 / 98,510 / 99,584 / 101,866 | 98,510 | 0.62 ms | 1.23 ms |

The native-engine prototype reached about 37% of the Node-native adapter's
median throughput and about 28% of Fastify's median throughput on this run. Its
p99 was 8.80 ms versus 2.51 ms and 1.23 ms.

This is a shared-host measurement, not a dedicated-host certification, but the
ordering was consistent across all five interleaved trials and the margin is
far larger than the host variance observed in the M5 gate reports. The native
performance gate is not met.

Streaming, bounded response backpressure, request decompression, TLS
SNI/wildcard/mTLS/OCSP/reload, HTTP/3 configuration, request/response trailers,
and optional package scaffolding are implemented in the prototype, but
client-disconnect cancellation, HTTP/3 end-to-end coverage, ACME, protocol
suites, and the platform prebuilt matrix remain open. The performance result is
already sufficient to invoke the ADR 0035 decision gate; see
[ADR 0036](../../docs/adr/0036-node-adapter-native-transport-exception.md)
for the resulting scope decision.

## Reproduction

```sh
node benchmarks/node/build-native-engine-addon.mjs
taskset -c 2 node benchmarks/node/keldstone_native_engine_baseline.mjs 127.0.0.1:3107
taskset -c 2 node benchmarks/node/keldstone_adapter_baseline.mjs 127.0.0.1:3104
taskset -c 2 node benchmarks/node/fastify_baseline.mjs 127.0.0.1:3102
# Interleave trials:
taskset -c 8-11 oha --no-tui --output-format json -z 2s -c 64 http://127.0.0.1:3107/json
taskset -c 8-11 oha --no-tui --output-format json -z 2s -c 64 http://127.0.0.1:3104/json
taskset -c 8-11 oha --no-tui --output-format json -z 2s -c 64 http://127.0.0.1:3102/json
```
