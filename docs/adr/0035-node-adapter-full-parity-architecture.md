# ADR 0035: Node adapter full-parity architecture

- Status: Accepted
- Date: 2026-12-26
- Scope: Node adapter runtime modes, parity scope, TLS boundary, Node baseline, and parity gates
- Related: [Node adapter full-parity roadmap](../node-parity-roadmap.md), [ADR 0010](0010-node-adapter-node-native-fallback.md), [ADR 0013](0013-node-adapter-tls-http2.md)

## Context

The Node adapter is currently a pure-TypeScript server on Node's HTTP/HTTPS/HTTP2
stacks. It passed the M5 reference JSON performance gate, but it implements only
a subset of Keldstone and cannot reproduce the Rust engine's protocol behavior or
serve HTTP/3. The project has now committed to full parity as a release goal,
including transport and protocol parity.

At the same time, the earlier N-API bridge (pure Rust listener/routing with a
JavaScript dispatch bridge) missed the performance gate. Reintroducing native
code without an explicit architecture and gate would risk either silently
weakening parity or turning the Node adapter into a slow second rewrite.

## Decisions

1. **Full parity has four layers.** Application parity and contract/tooling
   parity are required in both runtime modes. Transport/protocol parity,
   including HTTP/3 and exact engine-level behavior, is required in the
   native-engine runtime.
2. **One shared TypeScript application layer, two transports.** Router, handlers,
   middleware, validation, contracts, OpenAPI/client generation, sessions, static
   files, SSE, WebSockets, and other application features remain in TypeScript.
   Node-native and native-engine transports feed the same application layer.
   This avoids implementing each feature twice.
3. **Native transport is a fresh N-API bridge.** The previous bridge is not
   restored as-is. The 0.5 spike must pass protocol, streaming, cancellation, and
   performance gates for HTTP/1.1, TLS, and HTTP/2 before the preview can be
   promoted. HTTP/3 is part of the 1.0 parity gate.
4. **Native runtime becomes the default when installed at 1.0.** The Node-native
   runtime remains the portable fallback with application/contract parity and
   documented transport exceptions. Full parity certification applies to the
   native-engine runtime.
5. **Core gate and ecosystem tier are separate.** The 1.0 gate covers the
   `keldstone` core framework plus the contract/client path and the platform
   services those features need (including shared session/rate-limit stores).
   Separate companion crates are tracked in an ecosystem tier; they require an
   explicit scope decision to enter the 1.0 gate.
6. **Native mode has a Keldstone-native TLS/transport configuration.** Node's
   `https` options do not map one-for-one to rustls. Native mode exposes a
   documented Keldstone TLS configuration (PEM, SNI, reload, mTLS, OCSP, ACME) with
   mapping guidance for common cases; Node-native mode keeps Node TLS options.
7. **Node 22+ is the 1.0 baseline.** The current Node 20+ declaration is retired
   for the 1.0 release; Node 20 is end-of-life. CI covers all supported Node
   versions.
8. **If the native bridge misses its gate, a new ADR decides.** The project
   chooses between an all-native rewrite and an explicit, documented exception to
   full transport parity. It does not silently relabel Node-native behavior as
   full parity.

## Consequences

- The 0.3 and 0.4 waves can proceed as TypeScript application work without
  waiting for the native bridge.
- The native transport is isolated behind the transport boundary; application
  features are not reimplemented per runtime.
- The 0.5 bridge spike is a hard go/no-go point. Native packaging, TLS mapping,
  and platform support remain design work for that spike, not assumptions hidden
  in this ADR.
- The parity matrix in the roadmap is the normative status list. A new
  application-facing Rust feature needs a Node row and target release; Rust-only
  exceptions are explicit.

## Immediate implementation order

1. Complete the 0.3 web-runtime parity wave.
2. Add the shared contract/schema source for Node routes and complete 0.4.
3. Time-box the 0.5 native transport spike with protocol and performance gates.
4. Certify 1.0 only after all core rows are green in the required modes.
