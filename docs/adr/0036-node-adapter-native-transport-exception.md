# ADR 0036: Node adapter native transport gate exception

- Status: Accepted
- Date: 2026-12-26
- Scope: Node adapter 0.5 native transport promotion and 1.0 certification scope
- Related: [ADR 0035](0035-node-adapter-full-parity-architecture.md), [ADR 0010](0010-node-adapter-node-native-fallback.md), [Node adapter parity roadmap](../node-parity-roadmap.md), [pinned native gate report](../../benchmarks/results/2026-12-26-native-engine-spike-pinned.md)

## Context

ADR 0035 committed the Node adapter to full parity through one shared
TypeScript application layer and two transports. It required the 0.5 N-API
native transport to pass protocol, streaming, cancellation, and performance
gates before promotion, and it required a new ADR if the bridge missed its gate:
the project must choose between an all-native rewrite and an explicitly
documented exception to full transport parity.

The spike implemented HTTP/1.1, native TLS, h2c/HTTP2, streaming request and
bounded response bodies, streaming compression/decompression, trailers,
SNI/wildcard, mTLS, OCSP, certificate reload, HTTP/3 configuration, and an
optional package loader. On the pinned reference JSON workload (server CPU 2,
load generator CPUs 8-11, 64 connections, 2 s, five interleaved trials), the
native engine recorded a median 27,261 req/s and 8.80 ms p99, versus 72,660
req/s and 2.51 ms p99 for the Node-native adapter and 98,510 req/s and 1.23 ms
p99 for Fastify 5. The native engine was last in every trial; the gap is far
larger than the shared-host variance recorded in earlier gate reports. The
performance gate is missed even before considering the remaining protocol,
client-disconnect cancellation, HTTP/3 end-to-end, ACME, and platform-prebuilt
work.

## Decisions

1. **Invoke the ADR 0035 documented-exception path.** Do not begin an all-native
   rewrite now. The measured runtime and maintenance cost does not justify
   replacing the established shared TypeScript application layer.
2. **Keep the Node-native runtime as the shipping default for 1.0.** The
   pure-TypeScript runtime carries application and contract parity and requires
   no native binary.
3. **The native-engine transport remains an optional experimental preview.**
   It is not promoted to the default, is not required by the Node adapter 1.0
   package, and its optional package/prebuilt matrix is not a 1.0 blocker.
4. **Node adapter 1.0 certification is scoped to Node-native application and
   contract parity.** Native-only transport protocol rows remain tracked as
   `Partial`/`No` documented exceptions in the parity matrix; full transport
   parity, HTTP/3 promotion, and native default-runtime certification are
   deferred to a separately approved future program.
5. **No re-scope by stealth.** Any future promotion of the native transport
   requires a new ADR with gate evidence: the public adapter's reference
   performance criterion, protocol/streaming/cancellation suites, HTTP/3
   end-to-end tests, and dedicated-host results. Until then, the native
   prototype stays opt-in and its evidence remains in the roadmap.

## Consequences

- The 1.0 gate no longer claims native transport parity; the parity matrix and
  roadmap record the exception explicitly.
- The native-engine prototype and optional package can continue as
  opportunistic work, but they do not block Node-native releases or require
  platform prebuilt binaries for 1.0.
- Native transport features that already work (TLS, streaming, trailers,
  bounded backpressure, and the shared pipeline) remain available for
  experiments and future re-evaluation.
- The project avoids the prior failure mode of relabeling Node-native behavior
  as full transport parity or silently abandoning a committed gate.
