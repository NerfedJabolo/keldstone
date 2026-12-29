# Native-engine transport spike — shared-host smoke

Date: 2026-12-26
Node: v26.13.1
Load generator: oha 1.17.0
Workload: `GET /json` (`{"message":"hello","items":[1,2,3]}`)
Connections: 64
Duration: 2 seconds per trial
Trials: 3, interleaved across servers
Handlers: asynchronous reference handlers
Host: shared development host (not pinned, not dedicated)

Servers were started from:

- `benchmarks/node/keldstone_native_engine_baseline.mjs` with the release
  `keldstone-node-native` addon (`benchmarks/node/build-native-engine-addon.mjs`)
- `benchmarks/node/keldstone_adapter_baseline.mjs` (Node-native runtime)
- `benchmarks/node/fastify_baseline.mjs` (Fastify 5)

## Results

| Server | Requests/sec (three trials) | Median req/s | p99 median |
| --- | --- | ---: | ---: |
| Native-engine prototype | 27,810 / 30,770 / 36,756 | 30,770 | 7.91 ms |
| Node-native adapter | 39,147 / 30,752 / 46,599 | 39,147 | 4.42 ms |
| Fastify baseline | 43,500 / 47,704 / 75,561 | 47,704 | 2.66 ms |

The native-engine prototype is functional for HTTP/1.1, native TLS, h2c, and
secure HTTP/2 through the shared TypeScript pipeline. On this shared host its
`/json` throughput trails both the Node-native adapter and Fastify, and its p99
is higher. Run-to-run variance was substantial.

This is a smoke measurement, **not** the 0.5 performance gate and not a
dedicated-host certification. The native transport remains opt-in. The 0.5
gate still requires streaming, cancellation, backpressure, HTTP/3, protocol
tests, and dedicated-host performance measurement; if the bridge cannot meet
the gate after the bounded work, ADR 0035 requires a new decision between the
all-native option and an explicitly documented transport exception.

## Reproduction

```sh
node benchmarks/node/build-native-engine-addon.mjs
node benchmarks/node/keldstone_native_engine_baseline.mjs 127.0.0.1:3107
node benchmarks/node/keldstone_adapter_baseline.mjs 127.0.0.1:3104
node benchmarks/node/fastify_baseline.mjs 127.0.0.1:3102
oha --no-tui --output-format json -z 2s -c 64 http://127.0.0.1:3107/json
```
