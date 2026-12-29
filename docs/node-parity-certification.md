# Node adapter parity certification status

Date: 2026-12-28
Roadmap: [Node adapter full-parity roadmap](node-parity-roadmap.md)
Architecture: [ADR 0035](adr/0035-node-adapter-full-parity-architecture.md),
[ADR 0036](adr/0036-node-adapter-native-transport-exception.md)
Status: **experimental release ready; 1.0 certification deferred pending external dedicated-host performance evidence**

## Scope

ADR 0036 scopes Node adapter 1.0 certification to Node-native application and
contract parity. Native-engine transport rows remain documented optional
preview exceptions and are not 1.0 blockers.

## Implemented evidence

- All Node-native application, contract, tooling, and ecosystem rows in the
  parity matrix are `Yes`: routing, middleware, validation, auth/principals,
  sessions/CSRF/flash/cookies, rate limiting, caching, idempotency, metrics,
  tracing, static files, CORS/security/trusted proxies, compression and
  request decompression, streaming, multipart, SSE, HTTP/1.1 and HTTP/2
  WebSockets, trailers, TLS/SNI/mTLS/OCSP/reload, ACME, SQL and Redis stores,
  JWT/JWKS/OIDC, Argon2id, Casbin, contracts, manifests, OpenAPI, generated
  clients, CLI scaffolding, and the shared Rust/Node corpus.
- Verification at this status:
  - `pnpm --filter keldstone-node test`: 93 tests passing.
  - `node scripts/check-node-parity.mjs`: all remaining Partial/No rows are
    documented native-preview exceptions or pending dedicated-host gates
    (95 Yes, 8 Partial, 3 No, 4 N/A, 0 unexplained).
  - `node --test packages/node/tests/native.test.mjs`: 10 tests passing
    (optional preview).
  - `pnpm --filter keldstone-client test:e2e`: 2 tests passing (generated clients
    against real Node and Rust contract servers with shared HTTP cases).
- Shared-host performance evidence:
  - M5 Node-native JSON gate report and resource-capped recheck;
  - pinned native-engine gate failure and [ADR 0036](adr/0036-node-adapter-native-transport-exception.md);
  - [TLS/HTTP2 shared-host diagnostic](../benchmarks/results/2026-12-26-node-tls-http2-shared-host-diagnostic.md).
  These are diagnostic/shared-host records and are not dedicated-host gate
  results.

## Outstanding certification blocker

The required Node-native dedicated-host performance gates for JSON, TLS, and
HTTP/2 have not been executed:

- registered protocol: [TLS/HTTP2 performance protocol](../benchmarks/tls-http2-performance-protocol.md)
  and [H1 performance protocol](../benchmarks/performance-protocol.md);
- required environment: dedicated Linux host, or CPU-isolated cores allocated
  exclusively to the benchmark; server and load generator on separate CPU
  sets; 7 paired trials, 5 s measured duration, 5 s warmup per selected
  workload, server resource sampling retained;
- current environment: shared development host (Linux 7.0.0-44-generic, Intel
  Core Ultra 5 125U, 14 logical CPUs) with no dedicated host or exclusively
  allocated CPU-isolated cores; shared-host load was present during diagnostics.

Because the protocols prohibit dedicated-host performance claims from shared
hosts and require dedicated or exclusively isolated execution, the 1.0
operational parity row cannot be certified here. The Node-native application
and contract parity rows are complete; the native-engine transport rows remain
documented exceptions under ADR 0036. The adapter is instead published as
`0.3.0-experimental.0` with no performance claim; 1.0 promotion remains gated
on the dedicated-host results below.

## Required next step

On an eligible dedicated host, run the pre-registered gate commands:

```sh
# Node-native JSON/H1 reference gate
SERVER_CPUS=... LOADGEN_CPUS=... WORKLOADS=json TRIALS=7 DURATION=5s \
  WARMUP=5s OHA=/path/to/oha SERVERS="adapter fastify" \
  benchmarks/scripts/run-baselines.sh

# Node-native HTTPS JSON gate
PROTOCOL=tls SERVERS="adapter-tls fastify-tls" WORKLOADS=json \
  TRIALS=7 DURATION=5s WARMUP=5s WARMUP_WORKLOADS=all \
  SERVER_CPUS=... LOADGEN_CPUS=... SERVER_RESOURCE_SAMPLE=1 \
  OHA=/path/to/oha benchmarks/scripts/run-tls-http2-baselines.sh

# Node-native secure HTTP/2 JSON gate
PROTOCOL=h2 SERVERS="adapter-h2 fastify-h2" WORKLOADS=json \
  TRIALS=7 DURATION=5s WARMUP=5s WARMUP_WORKLOADS=all \
  SERVER_CPUS=... LOADGEN_CPUS=... SERVER_RESOURCE_SAMPLE=1 \
  OHA=/path/to/oha benchmarks/scripts/run-tls-http2-baselines.sh
```

Record host metadata, isolation mechanism, certificate SHA-256, versions, and
resource sidecars as required by the protocols. If a gate misses, record the
reproducible miss and invoke the separate bounded ADR 0004 decision before
changing implementation or fallback policy. No 1.0 certification claim is made
until those dedicated-host results are recorded.
