# Node adapter full-parity roadmap

**Status:** Approved for implementation
**Date:** 2026-12-26
**Baseline:** `keldstone-node` 0.3.0-experimental.0
**Target:** `keldstone-node` 1.0.0 Node-native application/contract parity; native transport deferred
**Architecture decisions:** [ADR 0035](adr/0035-node-adapter-full-parity-architecture.md), [ADR 0036](adr/0036-node-adapter-native-transport-exception.md)
**Supersedes:** the prior “parity deferred” planning position in [the Node adapter guide](node-adapter.md)

## 1. Purpose

Node adapter parity is now a committed program rather than a future nice-to-have.
This document defines what “full parity” means, proposes an architecture, and
sets release gates. The five architecture decisions in section 8 were approved
on 2026-12-26 and are recorded in [ADR 0035](adr/0035-node-adapter-full-parity-architecture.md).
The 0.5 native-engine spike missed its performance gate; [ADR 0036](adr/0036-node-adapter-native-transport-exception.md)
invokes the documented transport exception and keeps the native transport as an
optional preview while Node-native remains the 1.0 default.

The current adapter already covers Keldstone’s routing, method handling, JSON
bodies, Standard Schema validation, response helpers, Problem Details, HTTP/1.1,
HTTPS, HTTP/2, timeouts, in-flight limits, and basic cancellation. It does not
cover most of the rest of the framework.

## 2. What “full parity” means

Parity has four layers. Full parity requires all four to be addressed; it does
not require Rust API names or Rust source code to appear in Node applications.

| Layer | Meaning | Node 1.0 requirement |
| --- | --- | --- |
| Application parity | The same user-facing web framework capabilities and semantics | All core rows `Yes` in both runtime modes |
| Contract and tooling parity | Routes defined in Node can produce manifests/OpenAPI and feed generated clients with the same contract model as Rust routes | All core rows `Yes` in both runtime modes |
| Transport and protocol parity | HTTP parsing, limits, framing, timeout phases, trailers, HTTP/2 behavior, HTTP/3, and exact engine-level behavior | All protocol rows `Yes` in the native-engine runtime |
| Performance and operational parity | Dedicated-host performance evidence, graceful shutdown, packaging, and supported Node versions | Required before parity certification |

### Runtime modes

The approved architecture uses two transport modes behind one TypeScript application layer:

- **Node-native runtime** — the current pure-TypeScript adapter on
  `node:http`, `node:https`, and `node:http2`. It has no native binary and is the
  portable/fallback runtime. It must reach application and contract parity.
- **Native-engine runtime** — the same TypeScript application layer using the
  Rust HTTP engine through a N-API transport bridge. It provides exact protocol
  behavior and HTTP/3. It must reach application and contract parity as well as
  transport and protocol parity.

The Node-native runtime is not expected to reproduce the Rust engine’s byte-level
protocol behavior; that is the purpose of the native-engine runtime.

### Equivalences, not copies

- Rust’s `Input` derive and compile-time routes map to TypeScript types, Standard
  Schema runtime validation, and contract metadata emitted by the Node adapter.
- Rust `keldstone-sqlx`/`keldstone-templates` APIs are not ported literally. Node
  applications use Node database/template ecosystems; first-party optional
  adapters are handled by the ecosystem tier in section 5.
- The native-engine runtime receives a documented Keldstone TLS/transport
  configuration. Node’s broad `https` options cannot be mapped one-for-one to
  rustls; this is an explicit API decision, not a hidden compatibility promise.

### Core parity versus ecosystem tier

The Node 1.0 gate covers the `keldstone` framework surface, the generated-client
contract path, and the platform services required by that surface (including
session stores). Separate companion crates and their Node equivalents are
tracked as an ecosystem tier and can be pulled into 1.0 only by a separate scope
decision.

## 3. Recommended architecture

### 3.1 One TypeScript application layer, two transports

The router, handlers, middleware, validation, contracts, OpenAPI generation,
sessions, static files, SSE, WebSockets, and other application features stay in
the shared TypeScript layer. The transport boundary is the only native boundary.

This avoids implementing every application feature twice. A request enters the
chosen transport, is normalized into the adapter’s request model, and dispatches
through the same TypeScript router and handler pipeline. Responses, streaming
bodies, trailers, cancellation, and backpressure cross the same boundary in
both modes.

The native transport should be a fresh N-API bridge, not a restoration of the
old bridge in `crates/keldstone-node`. The old bridge routed and dispatched in Rust
and missed the Fastify performance gate; its failure is recorded in [ADR 0010](adr/0010-node-adapter-node-native-fallback.md).
The new bridge moves only the HTTP transport, so a new performance and protocol
gate is required.

### 3.2 Alternatives considered

| Option | Result | Verdict |
| --- | --- | --- |
| A. Shared TypeScript application layer + Node-native and native-engine transports | One feature implementation; portable fallback; protocol parity and HTTP/3 in native mode | **Recommended** |
| B. All-native runtime with Rust routing and a JavaScript handler bridge | Potentially closest to the Rust runtime, but rewrites the adapter and revives the rejected bridge architecture | Not recommended as the first step |
| C. Node-native runtime only | Can reach application parity, but cannot reach engine/protocol parity or HTTP/3 | Insufficient for this program |

If the native bridge cannot pass its gate, option B is the fallback architecture
decision, not an automatic downgrade of the parity requirement.

## 4. Release plan

### 0.3.0 — Web runtime parity

Goal: close the application-feature gap that does not depend on native
transport.

- Route groups; app/group/route middleware; guards.
- Raw handlers; fallback, method-not-allowed, and status handlers.
- Request-scoped extensions/state and request ids.
- URL-encoded forms; multipart text and file fields with bounded spooling.
- Streaming request bodies; streaming responses; SSE.
- HTTP/1.1 WebSockets; content negotiation.
- Static files; CORS; security headers; trusted proxies; request limits.
- Cookies, signed/private cookies, sessions, CSRF, flash.
- Configurable body limits, cancellation cleanup, and per-route limits.

Gate: the Node adapter test suite imports the shared Rust fixture corpus for
these capabilities; no new Rust core feature in scope is left without a Node
row.

### 0.4.0 — Contracts, security, and operations parity

Goal: make Node-defined routes first-class in the Keldstone contract and client
tool pipeline, then finish the operational surface.

- Contract metadata for Node routes: operation ids, names, summaries,
  descriptions, tags, security metadata, and route inputs.
- Manifest versions 1, 2, and 3 and OpenAPI 3.1 generation from Node routes.
- Standard JSON Schema or explicit route schema metadata where Standard Schema
  does not expose a JSON Schema.
- Generated TypeScript client from Node-defined routes, including the existing
  client e2e harness.
- Auth extractors (Bearer, Basic, API key); authorization/principals; CSRF and
  security integration points.
- Rate limiting; response cache; idempotency; metrics; health; tracing/request
  logging.
- Test helpers equivalent to Keldstone’s testing surface.
- Optional Node adapters for Redis and SQL session stores.

Gate: a TypeScript-only route emits a contract that the existing client
generator consumes, and a generated client passes the e2e fixture against the
Node adapter.

### 0.5.0 — Transport hardening and native-engine preview

Goal: finish transport-level features that can be delivered independently and
prove the native-engine architecture.

- Configurable TLS options; SNI/wildcard convenience; certificate reload;
  mTLS; OCSP response attachment; ACME integration.
- Request/response trailers; streaming compression and streaming request decompression.
- HTTP/2 extended-CONNECT WebSockets and permessage-deflate.
- New N-API native-engine transport: HTTP/1.1, TLS, HTTP/2, request/response
  streaming, cancellation, and backpressure through the shared TypeScript layer.
- Native packaging as an optional prebuilt package; the pure-TypeScript runtime
  remains installable without it.

Gate: the native transport passes protocol, streaming, cancellation, and
performance tests for HTTP/1.1 and HTTP/2 before it can carry the 1.0 parity
label. The preview is opt-in until this gate passes. The measured gate failed
on performance; see [ADR 0036](adr/0036-node-adapter-native-transport-exception.md)
and the [pinned report](../benchmarks/results/2026-12-26-native-engine-spike-pinned.md).

### 1.0.0 — Node-native application/contract certification

Goal: certify application and contract parity in the Node-native runtime and
keep the native-engine transport as the optional preview documented by ADR 0036.

- Node 22+ baseline, CI parity tests on all supported Node versions, updated
  documentation and migration notes, and final application/contract sign-off.
- Dedicated-host performance evidence for the Node-native JSON, TLS, and
  HTTP/2 reference gates; native HTTP/3 certification is deferred with the
  native transport exception.
- The native-engine transport does not become the default and its protocol,
  cancellation, HTTP/3, and platform-prebuilt rows remain documented
  `Partial`/`No` exceptions in the matrix.

Gate: all core application/contract rows are `Yes` in the Node-native runtime;
native-engine transport rows are documented exceptions under ADR 0036 and are
not 1.0 blockers for the Node-native runtime; dedicated-host Node-native
JSON/TLS/HTTP2 performance evidence must also be recorded before 1.0
certification.

Certification status: all Node-native application/contract rows are `Yes`, and
the only outstanding 1.0 item is dedicated-host performance evidence. See the
[Node adapter parity certification status](node-parity-certification.md).

## 5. Parity matrix

Legend: **Yes** = implemented; **Partial** = simplified or different behavior;
**No** = absent; **N/A** = Rust-specific or deliberately not applicable;
**Both** = shared TypeScript application layer; **Native** = native-engine
runtime; **Eco** = optional ecosystem adapter (required for a core feature where
noted). Targets are the intended release for the row, not a promise that every
row lands in the first commit of that release.

### 5.1 Routing, dispatch, and request lifecycle

| Capability | Current | Target | Path |
| --- | --- | --- | --- |
| Static, parameter, and catch-all route patterns with priority/backtracking | Yes | — | Both |
| Method helpers, arbitrary `route(method, path)`, method normalization | Yes | — | Both |
| Automatic HEAD/OPTIONS, `Allow`, 405, and `OPTIONS *` | Yes | — | Both |
| Duplicate-conflict detection and frozen registration after listen | Yes | — | Both |
| Route groups and prefixes | Yes | 0.3 | Both |
| App/group middleware ordering | Yes | 0.3 | Both |
| Route-level middleware/layers | Yes | 0.3 | Both |
| Guards | Yes | 0.3 | Both |
| Raw handlers | Yes | 0.3 | Both |
| Fallback, method-not-allowed, and custom status handlers | Yes | 0.3 | Both |
| Route metadata: name, summary, description, tags, operation id | Yes | 0.4 | Both |
| Compile-time input contracts | Yes (TypeScript route input inference, Standard Schema validation, and explicit/raw Standard JSON Schema contracts) | 0.4 | Both |
| Percent-decoding and form-query rules | Yes | — | Both |
| Request deadline, cancellation signal, in-flight bound | Yes | 0.3 | Both |
| Cooperative cancellation token equivalent | Yes | 0.3 | Both |

### 5.2 Inputs, bodies, and validation

| Capability | Current | Target | Path |
| --- | --- | --- | --- |
| JSON and `+json` body parsing | Yes | — | Both |
| URL-encoded form bodies | Yes | 0.3 | Both |
| Multipart text/file bodies with bounded spooling | Yes (streamed parsing, incremental spooling, compressed multipart decode; pre-buffered middleware bodies use the buffered fallback) | 0.3 | Both |
| XML, YAML, and MessagePack bodies | Yes (runtime parsing, response helpers, contract formats, and OpenAPI media types; generated manifests reject them like Rust) | 0.4 | Both |
| Params/query/body Standard Schema validation | Yes | — | Both |
| Header/cookie input schemas | Yes | 0.3 | Both |
| Constraint metadata for contract emission | Yes (explicit route contract constraints) | 0.4 | Both |
| Normalized validation issue codes | Yes (missing, duplicate, invalid, invalid_value, invalid_encoding, invalid_json, invalid_body) | 0.4 | Both |
| Configurable server/route body limits | Yes | 0.3 | Both |
| Streaming request bodies | Yes (raw routes; typed/multipart remain buffered) | 0.3 | Both |
| Request trailers | Yes in Node-native (buffered/streamed HTTP/1.1 and HTTP/2 request trailers); native preview HTTP/3 and streaming-request trailers remain documented exceptions under ADR 0036 | 0.5 | Both |
| Raw request-body access | Yes (buffered/streamed body, raw target/version/peer port/protocol, trailers, query, and headers) | 0.3 | Both |
| Request-scoped state/extensions | Yes | 0.3 | Both |
| Request id and correlation metadata | Yes | 0.3 | Both |

### 5.3 Responses, errors, and context

| Capability | Current | Target | Path |
| --- | --- | --- | --- |
| JSON/text/raw/empty/redirect/problem helpers | Yes | — | Both |
| Status and header validation | Yes | — | Both |
| Problem Details and validation error shape | Yes | — | Both |
| 404/405/413/503/504 mapping | Yes | — | Both |
| HEAD body suppression and 204/205/304 handling | Yes | — | Both |
| Streaming responses | Yes | 0.3 | Both |
| SSE | Yes | 0.3 | Both |
| Response trailers | Yes in Node-native (buffered/streamed HTTP/1.1 and HTTP/2 response trailers); native preview HTTP/3 trailers remain a documented exception under ADR 0036 | 0.5 | Both |
| Content negotiation and `Vary: Accept` | Yes | 0.3 | Both |
| Response compression | Yes (buffered; streaming tracked below) | 0.3 | Both |
| Streaming compression | Yes (opt-in streaming zlib transform; SSE excluded) | 0.5 | Both |
| Request decompression | Yes (buffered, fallback, and raw streaming routes decode before middleware; streaming handlers consume decoded chunks incrementally) | 0.3 | Both |
| Streaming request decompression | Yes (raw and multipart streams decode through bounded zlib transforms) | 0.5 | Both |
| Handler error isolation via `onError` | Yes | — | Both |
| Panic-equivalent failure isolation | Yes (thrown/rejected handler, middleware, stream, and WebSocket failures are isolated per request; Node process-level uncaught events remain runtime scope) | — | Both |
| Template rendering | N/A (Node template ecosystem) | Eco | Eco |

### 5.4 Middleware and platform layers

| Capability | Current | Target | Path |
| --- | --- | --- | --- |
| CORS | Yes | 0.3 | Both |
| Security headers | Yes | 0.3 | Both |
| Trusted proxies and `Forwarded` handling | Yes | 0.3 | Both |
| Request limits: concurrency, timeout, body | Yes (server and middleware limits with queue timeout, cancellation, and body caps) | 0.3 | Both |
| Static files, ranges, `If-Range`, directory listings | Yes | 0.3 | Both |
| Cookies, signed cookies, private cookies | Yes | 0.3 | Both |
| Sessions, memory store, sliding TTL, key rotation | Yes | 0.3 | Both |
| CSRF | Yes | 0.3 | Both |
| Flash messages | Yes | 0.3 | Both |
| Auth extractors: Bearer, Basic, API key | Yes | 0.4 | Both |
| Authorization/principals/guards | Yes | 0.4 | Both |
| Rate limiting | Yes (memory backend and custom store interface; Redis ecosystem pending) | 0.4 | Both |
| Response cache | Yes (memory backend and custom store interface; Redis ecosystem pending) | 0.4 | Both |
| Idempotency | Yes (memory backend and custom store interface; Redis ecosystem pending) | 0.4 | Both |
| Metrics (Prometheus) | Yes | 0.4 | Both |
| Health checks | Yes | 0.4 | Both |
| Tracing/request logging | Yes | 0.4 | Both |
| OpenTelemetry integration | Yes (optional metrics bridge and Rust-compatible request span adapter; no SDK/exporter bundled) | 0.5 | Both |
| Testing helpers | Yes (real loopback listener across all transports; no synthetic in-process dispatcher) | 0.4 | Both |
| Redis session/rate-limit/idempotency/cache stores | Yes (generic Redis client adapter with Rust-compatible keys, Lua scripts, and idempotency/cache wire format) | 0.4 | Eco |
| SQL session stores | Yes (generic SQL client adapter for the Rust `keldstone_sessions` table with PostgreSQL/MySQL/SQLite placeholders and optional transactions) | 0.4 | Eco |
| JWT/JWKS/OIDC authentication adapter | Yes (Node crypto JWT/JWKS verifier, OIDC discovery and nonce checks, static/remote JWKS caching, bearer middleware with Principal) | Eco | Eco |
| Argon2id password hashing adapter | Yes (PHC Argon2id with OWASP defaults, random salts, sync/async APIs, bounds, rehash detection, Node crypto or optional argon2 fallback) | Eco | Eco |
| Casbin authorization adapter | Yes (generic `enforce` enforcer adapter using principal, matched route template or path, and method; fail closed) | Eco | Eco |
| SQLx-style database wrapper | N/A (Node database drivers) | Eco | Eco |

### 5.5 Transport and protocol

| Capability | Current | Target | Path |
| --- | --- | --- | --- |
| HTTP/1.1 cleartext | Yes | — | Both |
| Native-engine N-API transport | Partial (HTTP/1.1, native TLS with SNI/wildcard/mTLS/reload/OCSP, h2c, secure HTTP/2, streamed request handoff, bounded streamed response handoff, and HTTP/3 option through the shared TypeScript dispatcher; shared-host smoke recorded; cancellation/packaging/gates pending; documented ADR 0036 exception) | 0.5 | Native |
| HTTPS with Node TLS options | Yes | 0.5 (native mapping) | Both / Native |
| HTTP/2 secure and prior-knowledge h2c | Yes | — | Both |
| HTTP/1.1 `Upgrade: h2c` | No in Keldstone | N/A | N/A |
| HTTP/3 over QUIC | Partial (native listener option wired; Node HTTP/3 client/e2e coverage pending; documented ADR 0036 exception) | 1.0 | Native |
| WebTransport and HTTP/3 extended CONNECT | No in Keldstone | N/A | N/A |
| HTTP/1.1 WebSockets | Yes (dedicated routes with upgrade middleware, session/cookie/auth context, and handshake headers) | 0.3 | Both |
| WebSocket `permessage-deflate` | Yes | 0.3 | Both |
| HTTP/2 extended-CONNECT WebSockets | Yes in Node-native (RFC 8441 CONNECT on h2c and secure HTTP/2, with h2c e2e coverage and shared middleware/session/auth context); native preview remains a documented ADR 0036 exception | 0.5 | Both |
| HTTP/2 WebSocket compression | Yes in Node-native (permessage-deflate negotiation and compressed frames); native preview remains a documented ADR 0036 exception | 0.5 | Both |
| Request/response streaming and backpressure | Yes (raw and multipart request streams plus backpressured buffered/compressed response streams; typed bodies buffer like Rust) | 0.3 | Both |
| Request/response trailers | Partial (native HTTP/1.1 and HTTP/2 buffered/streamed coverage; HTTP/3 e2e pending; documented ADR 0036 exception) | 0.5 | Native |
| Engine header limits, parser behavior, and timeout phases | No (documented ADR 0036 native preview exception) | 1.0 | Native |
| h2spec and engine protocol requirements parity | No (documented ADR 0036 native preview exception) | 1.0 | Native |
| HTTP/3 0-RTT for safe methods and Alt-Svc | Partial (native early-data option wired; Node e2e pending; documented ADR 0036 exception) | 1.0 | Native |
| TLS SNI and wildcard convenience | Yes (native addon SNI entries and Node-native `createSniCallback` helper; tested) | 0.5 | Both |
| Certificate reload | Yes (native addon default/SNI reload APIs and Node-native `setSecureContext`; tested) | 0.5 | Both |
| mTLS | Yes (native addon client-CA and Node-native `ca`/`requestCert` options; tested) | 0.5 | Both |
| OCSP response attachment | Yes (native addon DER/reload APIs and Node-native `ocspResponse`; stapling verified with `openssl s_client -status`) | 0.5 | Both |
| ACME certificate provisioning | Yes (HTTP-01 provisioner with JWS/CSR, account credential reuse, challenge route, order polling, install callback; mock-CA e2e and CSR verification) | 0.5 | Both |
| Graceful shutdown | Yes (stops listener, closes WebSocket endpoints and tracked HTTP/2 sessions; verified with open HTTP/2 clients) | — | Both |
| Node TLS/HTTP limits and timeout-phase parity | Partial (documented ADR 0036 native preview exception) | 1.0 | Native |

### 5.6 Contracts, code generation, and tests

| Capability | Current | Target | Path |
| --- | --- | --- | --- |
| Manifest versions 1, 2, and 3 from Node routes | Yes | 0.4 | Both |
| OpenAPI 3.1 generation from Node routes | Yes | 0.4 | Both |
| OpenAPI HTML docs viewer and scalar/ReDoc/Swagger presets | Yes | 0.4 | Both |
| Operation metadata and security schemes | Yes (explicit route metadata, schemes, and requirements) | 0.4 | Both |
| Standard JSON Schema / explicit contract schemas | Yes (explicit narrow schemas, raw JSON Schema lowering, OpenAPI preservation, Standard JSON Schema extraction, and bounded 32-bit integer inference) | 0.4 | Both |
| Generated TypeScript client from Node routes | Yes | 0.4 | Both |
| Client generation parity tests against Node routes | Yes (shared manifest fixture e2e) | 0.4 | Both |
| Test helpers for unit/integration parity | Yes | 0.4 | Both |
| Shared Rust/Node fixture corpus in CI | Yes (shared manifest plus shared route, error, query- and path-validation, and body HTTP cases run against both real contract servers) | Continuous | Both |
| CLI/project scaffolding | Yes (`keldstone-node` CLI with api/web/full templates, routes/openapi inspection, client generator delegation, and dev script forwarding) | 1.0 | Eco |

### 5.7 Performance, packaging, and support

| Capability | Current | Target | Path |
| --- | --- | --- | --- |
| Dedicated-host JSON throughput/p99 parity | Partial (shared-host result only; dedicated-host gate pending) | 1.0 | Both |
| Dedicated-host TLS and HTTP/2 parity | Partial (pinned shared-host diagnostic recorded; adapter trails Fastify; dedicated-host gate pending) | 1.0 | Both |
| Dedicated-host HTTP/3 parity | No (documented ADR 0036 native preview exception) | 1.0 | Native |
| Pure-TypeScript install without native binary | Yes | — | Both |
| Optional prebuilt native-engine package | Partial (loader, release build, prepack scaffold, and platform-package resolution; signed per-platform prebuild matrix pending; documented ADR 0036 exception) | 0.5 | Native |
| Node 22+ as 1.0 baseline | Yes (packages declare Node 22+) | 1.0 | Both |
| CI on all supported Node versions | Yes (Node 22 and 24) | 1.0 | Both |

## 6. Verification strategy

1. **Shared fixture corpus.** Move or extend route, validation, error, and
   contract fixtures so both Rust and Node tests consume the same behavior
   cases. No application feature is complete until it has a Node fixture.
2. **Parity CI.** Run the Node adapter suite on all supported Node versions,
   against both runtimes where available, and fail when a matrix row marked
   complete has no test.
3. **Contract round-trips.** A Node-defined route must emit a manifest and
   OpenAPI document, and the generated client must pass the e2e fixture against
   the Node adapter.
4. **Protocol tests.** Reuse the Rust engine’s protocol/requirements suites for
   the native transport, including h2spec and HTTP/3 integration tests. The
   Node-native transport is compared for application behavior, not byte-for-byte
   engine behavior.
5. **Performance gates.** Publish dedicated-host results for JSON, TLS,
   HTTP/2, and HTTP/3. Do not claim native-engine parity from shared-host runs.
6. **Packaging tests.** Install and test the pure-TypeScript package and the
   optional native-engine package independently on each supported platform.
7. **Feature-admission rule.** A new Rust application-facing feature ships with
   a Node parity row and a target version. A Rust-only exception requires an
   explicit decision in the feature’s ADR and in this matrix.

## 7. Risks and decision gates

| Risk | Consequence | Mitigation |
| --- | --- | --- |
| Native N-API bridge misses the performance gate again | Full transport parity is delayed or requires option B | Spike in 0.5; dedicated-host gates; explicit go/no-go before 1.0 |
| Duplicate semantics in TypeScript application layer | Node behaves differently from Rust | Shared fixtures; contract round-trips; parity CI |
| TLS/HTTP configuration divergence | Node TLS options do not map to rustls | Define a native transport configuration API and separate Node-native TLS docs |
| Node HTTP stack limitations | Trailers, streaming, exact timeouts differ | Native engine transport for protocol rows; document Node-native exceptions |
| HTTP/3 and native packaging cost | Platform matrix and maintenance grow | Optional native package; Node-native fallback; platform list decision |
| Contract metadata not derivable from all validators | OpenAPI/client generation gaps | Standard JSON Schema plus explicit route schema metadata |
| Scope creep into every companion crate | Parity program never closes | Core-gate definition; ecosystem tier below |

The key go/no-go gate is the 0.5 native-engine spike. If it cannot pass the
protocol and performance gates after a bounded attempt, the project must choose
between option B (all-native runtime) and a documented exception to full
transport parity. It must not silently call the Node-native runtime full parity.

## 8. Approved decisions (2026-12-26)

1. **Native runtime default.** At 1.0, the native-engine runtime is the default
   when its package is installed; the Node-native runtime is the portable
   fallback.
2. **Core gate versus ecosystem tier.** The 1.0 gate covers the `keldstone` core
   framework plus the contract/client path and the platform services those
   features need. Separate companion crates are tracked in an ecosystem tier and
   require a separate scope decision to enter the 1.0 gate. Core sessions and
   rate-limiter stores are part of the gate.
3. **Native transport configuration.** Native mode exposes a Keldstone-native TLS
   configuration (PEM, SNI, reload, ACME, mTLS, OCSP) separate from Node
   `https` options, with documented mapping guidance for common cases.
4. **Node baseline.** Node 22+ is the 1.0 baseline; the Node 20+ declaration is
   retired. CI covers all supported Node versions.
5. **Option B trigger.** If the 0.5 bridge spike misses the performance or
   protocol gate, the project revisits the all-native option with a new ADR. It
   does not silently re-scope full transport parity.

## 9. Immediate next actions

1. Architecture decisions are recorded in [ADR 0035](adr/0035-node-adapter-full-parity-architecture.md).
2. Start the 0.3 web-runtime wave; add the parity matrix check to CI.
3. Design the shared contract/schema source for Node routes before implementing
   the 0.4 generator work.
4. Prototype the native transport in a time-boxed 0.5 spike with protocol and
   performance gates; do not merge it into the default path before the gate.
5. The Node adapter, limitations, roadmap, and README link to this roadmap;
   keep the matrix current as features land.
