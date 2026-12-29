# TLS/HTTP2 performance tooling readiness

- Date: 2026-12-26
- Protocol: [TLS/HTTP2 performance protocol](../tls-http2-performance-protocol.md)
- Status: baselines and runner smoke-tested; no dedicated-host run recorded;
  no performance claim

## Prepared

- Rust HTTP/2-over-TLS baselines:
  - `hyper-http2-baseline` (hyper 1.13, rustls, ALPN `h2`);
  - `keldstone-http2-engine-baseline` (raw Keldstone engine);
  - `keldstone-http2-framework-baseline` (typed framework diagnostic).
- Node TLS/HTTP2 baselines:
  - the public `keldstone-node` adapter baseline with
    `KELDSTONE_NODE_TRANSPORT=https|http2|h2c`;
  - the Fastify baseline with `FASTIFY_TRANSPORT=https|http2`.
- `benchmarks/scripts/run-tls-http2-baselines.sh`: shared ephemeral localhost
  certificate, trial interleaving, warmups, CPU placement, resource sampling,
  and summarizer support for the new labels.

The H1 cleartext baselines retain their default Cargo features; the Rust
HTTP/2 baselines require the `benchmarks` crate's `tls-http2` feature.

## Smoke checks

The runner was exercised with one trial and `SERVER_RESOURCE_SAMPLE=0` for:

```sh
PROTOCOL=h2 SERVERS="hyper-h2 keldstone-h2" WORKLOADS=static ...
PROTOCOL=h2 SERVERS="adapter-h2 fastify-h2" WORKLOADS=static ...
PROTOCOL=tls SERVERS="adapter-tls fastify-tls" WORKLOADS=json ...
```

Resource sampling was separately smoke-tested with `hyper-h2` (`static`) and
`adapter-h2` (`json`). The probes negotiated HTTP/2 for `h2` labels and HTTPS
HTTP/1.1 for `tls` labels. Raw smoke output remains under the gitignored
`benchmarks/results/raw/` tree and is not a baseline result.

## Not yet done

- No dedicated-host execution of the pre-registered Rust HTTP/2 or Node
  HTTPS/HTTP/2 gates.
- No optimization or fallback pass is authorized by this registration.
- No throughput, latency, CPU, or parity claim is published.
