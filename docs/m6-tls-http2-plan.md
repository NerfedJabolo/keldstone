# M6 plan: native TLS and HTTP/2

- Status: M6.0–M6.3 complete; M6.4 baselines/protocol complete and
  dedicated-host runs pending; Node TLS/HTTP2 follow-up complete
- Date: 2026-12-26
- Scope: native TLS and HTTP/2 for the Rust server
- M6.1 implements the public transport seam and HTTP/1.1 over TLS behind the
  `tls` feature; M6.2 adds feature-gated HTTP/2 over TLS and prior-knowledge
  h2c; M6.3 completes hardening, documentation, fuzz coverage, and release
  checks; M6.4 adds TLS/HTTP2 performance baselines and a separate
  pre-registered protocol; the Node adapter TLS/HTTP2 follow-up is complete

> HTTP/3 over QUIC was added after M6 as an opt-in follow-up; see
> [ADR 0020](adr/0020-http3-over-quic.md). The non-goals below describe the
> original M6 scope.

## Confirmed decisions (2026-12-26)

1. M6 is Rust-only. The Node adapter and generated TypeScript client do not
   change, and their package versions are not bumped. (The separate outside-M6
   Node TLS/HTTP2 follow-up is complete; see
   [ADR 0013](adr/0013-node-adapter-tls-http2.md).)
2. Prior-knowledge h2c is included; HTTP/1.1 `Upgrade: h2c` is excluded.
3. The TLS convenience API is single-certificate, TLS 1.2/1.3, with no mTLS,
   SNI routing, or hot reload. An advanced rustls escape hatch is allowed.
4. Protocol additions remain feature-gated and disabled by default.
   HTTP/1.1 remains the default and no Rust major release is required for the
   default build. The feature-gated `Version::Http2` addition is an explicit
   opt-in compatibility exception; a future major can clean up enum
   exhaustiveness.
5. HTTP/2 concurrency and memory defaults will favor safety first. Conservative
   defaults will be recorded before implementation and remain configurable so
   later tuning does not require an API change.
6. TLS/HTTP2 performance is a separate pre-registered protocol, not part of
   the M6 functional phases.

## M6.0 outcome (2026-12-26)

- [ADR 0011](adr/0011-tls-http2-foundations.md) records the rustls and
  `h2` foundations, scope exclusions, and feature-gated compatibility policy.
- [ADR 0012](adr/0012-m6-transport-api-and-limits.md) settles the additive
  transport API names, HTTP/2 safety defaults, and timeout/close mapping.
- [HTTP/2 requirements matrix](http2-requirements.md) records the M6
  protocol checklist.
- The test-only `transport_spike` module validates HTTP/1.1 over TLS and
  HTTP/2 over TLS through the existing `Service` seam:

  ```sh
  cargo test -p keldstone-http --features tls,http2
  ```

- Production crypto/HTTP2 dependencies and `Version::Http2` are feature-gated;
  no Node or TypeScript package changes were made.

## M6.1 outcome (2026-12-26)

- Public transport API implemented: `TransportConfig` (with `tls` and
  `handshake_timeout`), `TlsConfig` (`from_pem_files`, `from_pem`,
  `from_rustls`), `App::bind_transport`, `Server::bind_transport`, and
  `keldstone_http::serve_transport`.
- The TLS transport uses rustls's default AWS-LC-RS provider, TLS 1.2/1.3,
  ALPN `http/1.1`, and `Scheme::Https` through the existing HTTP/1.1 engine.
- TLS handshake deadlines default to 10 seconds and are configurable; TLS
  handshakes consume connection permits and failures do not stop the listener.
- HTTP/1.1 connection exit now performs a best-effort transport shutdown so
  TLS peers receive `close_notify` on normal, half-close, timeout, and error
  paths. Existing H1 TCP behavior and close-drain semantics remain covered by
  the unchanged H1 tests.
- Engine TLS tests cover scheme/keepalive/request bodies, TLS 1.2/1.3, ALPN,
  certificate/key loading failures, handshake timeout and untrusted clients,
  limits, phase timeouts, streaming, client half-close, graceful shutdown, and
  the `from_rustls` escape hatch. The framework test covers typed and raw
  routes through `App::bind_transport`.
- H1 cleartext tests and allocation budgets remain unchanged; no Node or
  TypeScript package changes were made.

## M6.2 outcome (2026-12-26)

- Public HTTP/2 configuration implemented: feature-gated `Http2Config` with
  validated `max_concurrent_streams` (default 32) and
  `max_in_flight_requests` (default 256) builders,
  `TransportConfig::http2`, and handshake deadlines for both `tls` and
  `http2`.
- TLS+HTTP/2 listeners offer ALPN `h2` then `http/1.1`; a no-ALPN or
  `http/1.1` selection uses the existing H1 engine. HTTP/2 without TLS is a
  prior-knowledge h2c listener. There is no sniffing or HTTP/1.1 Upgrade.
- The production h2 loop owns stream tasks, a shared per-server in-flight
  semaphore, buffered request bodies, stream-local errors, response
  backpressure, idle close, and GOAWAY graceful shutdown. The M6.0 test-only
  H2 spike was removed once the production loop tests landed.
- Semantic mapping covers authority/Host and scheme validation, target forms
  including `OPTIONS *`, repeated headers, `Expect: 100-continue`, trailers
  drained and discarded, CONNECT rejection, response status/body rules, date
  and content length, and connection-specific response-header stripping.
- Limits and timeouts cover body limits/read deadlines, `max_header_bytes` /
  `max_header_count`, per-connection and global stream limits, response
  capacity waits, idle close, and shutdown grace. Excess global streams reset
  with `REFUSED_STREAM` without reading a body.
- The slow-HEADERS gap is explicitly accepted with header-list, stream,
  connection, and idle limits and recorded in ADR 0012 and the requirements
  matrix.
- Engine tests cover TLS/h2 and h2c, error/limit paths, 100-continue,
  trailers, large flow-controlled bodies, stream errors, idle timeout,
  graceful shutdown, and grace expiry. Framework tests cover typed and raw
  routes over h2/TLS and h2c.
- The pinned h2spec 2.6.0 job (`scripts/h2spec.sh`) passes 146 tests in strict
  mode, skips the disabled server-push test, and fails none. CI runs it with
  the expanded `http2`/`tls` feature checks.
- No Node or TypeScript package changes, and no TLS/HTTP2 performance claim,
  were made.

## M6.3 outcome (2026-12-26)

- CI now covers default, `tls`, `http2`, `tls,http2`, and all-features
  combinations with tests, clippy, docs, and fuzz-feature compilation. The
  workspace all-features test, clippy, and rustdoc gates are explicit CI
  steps.
- A new `http2_semantics` fuzz target exercises Keldstone's request header/target
  conversion, outer-whitespace normalization, Host/authority comparison,
  Expect parsing, and response-header sanitization. The fuzz crate and the
  `fuzz,http2` library feature compile in CI; a short local campaign completed
  without a crash artifact.
- Runnable framework examples cover TLS with ALPN h2/h1 fallback
  (`examples/tls_http2.rs`) and prior-knowledge h2c (`examples/h2c.rs`).
- Final documentation adds a consolidated limitations page, links examples
  and limitations from the README and framework guide, and updates status,
  changelog, and README statements for the feature-gated release.
- H1 cleartext tests, allocation budgets, and the H1 requirements matrix
  remain unchanged. Node and TypeScript packages are unchanged.
- No TLS/HTTP2 performance measurement or claim is included; M6.4 remains a
  separate deferred track.

## M6.4 outcome (2026-12-26)

- Added HTTP/2-over-TLS baselines for hyper and Keldstone:
  `hyper-http2-baseline`, `keldstone-http2-engine-baseline`, and the diagnostic
  `keldstone-http2-framework-baseline`. They use the same reference routes and
  ALPN `h2`.
- Added `benchmarks/tls-http2-performance-protocol.md`, a new pre-registered
  protocol separate from the H1 cleartext protocol. It defines the Rust
  HTTP/2 engine gate, the framework diagnostic, and the Node HTTPS and secure
  HTTP/2 gates.
- Added `benchmarks/scripts/run-tls-http2-baselines.sh` with TLS certificate
  generation/sharing, trial interleaving, warmups, CPU placement, resource
  sampling, and the new labels; Node labels use the public adapter and
  Fastify.
- The H1 baselines keep their default-feature build; the Rust HTTP/2
  baselines are behind the `benchmarks` crate's `tls-http2` feature.
- The runner and baselines were smoke-tested. No dedicated-host gate result
  has been recorded, no optimization/fallback pass is authorized, and no
  TLS/HTTP2 performance claim is made.

## Summary

M6 adds direct HTTPS and HTTP/2 support to the Rust server without disturbing
the cleartext HTTP/1.1 path, the typed routing/contract model, or the Node
adapter. The recommended foundation is the `rustls` TLS implementation plus
the low-level `h2` crate for HTTP/2 framing, HPACK, stream state, and flow
control. Keldstone keeps ownership of listener lifecycle, protocol selection,
request/response translation, limits, timeouts, and graceful shutdown.

The work is split into a short decision/spike phase, a TLS-over-HTTP/1.1
phase, an HTTP/2 phase, and a hardening/release phase. Node adapter TLS/HTTP2
is separate follow-up work because the shipped adapter runs on Node's native
HTTP stack rather than the Rust engine.

## Current constraints

- [ADR 0001](adr/0001-engine-boundary.md) keeps routing, contracts, and
  middleware above the raw `Service` seam and anticipated TLS wrapping
  transport streams later.
- [ADR 0003](adr/0003-connection-model.md) makes an HTTP/1.1 connection
  sequential and allocation-budgeted. HTTP/2 multiplexing needs a separate
  concurrency and memory model inside the same limits discipline.
- Connection code in `crates/keldstone-http/src/conn.rs` is already generic over
  `AsyncRead + AsyncWrite`, but the public server entry point and accept loop
  are `TcpListener`-specific.
- `Scheme::Https` already exists; `Version` has HTTP/1.0 and HTTP/1.1
  variants plus the feature-gated `Version::Http2`. Request headers are
  borrowed views over H1 connection buffers (owned per-stream buffers for
  H2), and request bodies are buffered before dispatch.
- Request bodies are buffered for both HTTP/1.1 and the existing typed API;
  response bodies may stream. The allocation budget for a typed static GET on
  cleartext HTTP/1.1 must not change.
- The shipped Node adapter uses Node's built-in HTTP server, and the generated
  TypeScript client uses `fetch`; neither currently exposes M6 transport work.
- M6 does not change Node package versions or Node/TypeScript compatibility.
  The default Rust build keeps the HTTP/1.1 API and remains on the existing
  release line.
- The current performance protocol explicitly excludes TLS/HTTP2 and its
  dedicated-host gate is still pending. M6 functional work can proceed without
  making a performance claim.

## Goals

1. Serve HTTP/1.1 over TLS using `Scheme::Https` and the existing engine
   semantics.
2. Serve HTTP/2 over TLS with ALPN, preserving the same Rust framework routes,
   handlers, contracts, and response behavior.
3. Keep resource use bounded: connection limits, stream concurrency limits,
   request limits, response backpressure, and timeout/close behavior.
4. Add explicit TLS, HTTP/2, and transport documentation and examples.
5. Preserve the cleartext HTTP/1.1 API, allocation evidence, fuzz coverage, and
   Node adapter behavior.
6. Make protocol/transport additions opt-in at build time where practical.
7. Keep Node and TypeScript packages unchanged; do not require HTTP/2 for the
   default Rust API.

## Non-goals for M6

- HTTP/3/QUIC.
- WebSocket/CONNECT and HTTP/1.1 `Upgrade: h2c`.
- HTTP/2 server push and priority scheduling.
- Request-body streaming and multipart handling; request bodies remain
  buffered.
- Application-visible request/response trailers; HTTP/2 trailers are drained
  and ignored unless a later milestone adds them.
- TLS client authentication, SNI certificate routing, certificate hot reload,
  0-RTT, and OCSP stapling in the convenience API.
- Node adapter TLS/HTTP2 and Node-specific transport APIs (handled by the
  follow-up outside M6; see [ADR 0013](adr/0013-node-adapter-tls-http2.md)).
- TLS/HTTP/2 performance parity claims. A separate pre-registered performance
  protocol is required before those claims exist.

## Technical direction

| Topic | Recommendation |
|---|---|
| TLS | `rustls` with `tokio-rustls`; no OpenSSL/native-TLS dependency |
| HTTP/2 | `h2` crate for framing/HPACK/flow control; retain Keldstone ownership of stream dispatch and limits |
| Negotiation | TLS ALPN offers `h2` then `http/1.1` when both are configured; no ALPN falls back to HTTP/1.1 |
| Cleartext HTTP/2 | Prior-knowledge h2c via an explicit transport mode; no HTTP/1.1 Upgrade |
| API | Additive transport configuration; no new fields on `ServerConfig` |
| Features | Optional `tls` and `http2` Cargo features, disabled by default |
| Compatibility | HTTP/1.1 default/API unchanged; Node and TypeScript packages unchanged |
| Node | No Node/TypeScript changes in M6; Node TLS/HTTP2 is follow-up work |

Using `h2` is not a fallback to a full server stack such as hyper: Keldstone
still accepts connections, dispatches streams, owns the framework seam, and
implements limits, timeouts, and shutdown. Implementing an in-house HTTP/2
state machine and HPACK in this milestone is not recommended.

`rustls` and `h2` introduce new dependency categories. M6.0 should record the
choice and its consequences in an ADR, including the selected rustls crypto
provider and feature set.

## Architecture

### Transport and protocol selection

Refactor the accept loop behind an internal connection-handler seam while
keeping the existing public cleartext API and behavior unchanged:

1. Accept TCP under the connection permit and `max_connections`.
2. If TLS is configured, perform the handshake under a bounded handshake
   timeout (still holding the connection permit).
3. Select the protocol from ALPN; dispatch to HTTP/1.1 or HTTP/2.
4. Run the protocol connection under the existing shutdown watch and grace
   period.

For HTTP/1.1 over TLS, pass the TLS stream to the existing connection engine
with `Scheme::Https`; the HTTP/1.1 parser/writer logic stays unchanged.
For HTTP/2, the connection is driven by `h2::server::Connection`; stream tasks
run under a bounded concurrency model and report through the same shutdown
and graceful-drain path.

The HTTP/2 connection's `graceful_shutdown()` (GOAWAY) should be used for
server shutdown, followed by draining active streams within
`shutdown_grace`. H1's connection-specific close-drain behavior remains
unchanged.

### Crate and feature layout

Keep the new code in the existing semantic seam rather than introducing a
second framework layer:

- `keldstone-http` gains feature-gated transport/TLS/HTTP2 modules and types.
- `keldstone` exposes feature-gated public server methods and re-exports the TLS
  and HTTP/2 configuration types.
- No dependency is added to the default HTTP/1.1 cleartext build.
- The Node packages and generated client do not depend on these features.

Working feature names:

- `tls`: TLS transport and HTTP/1.1-over-TLS.
- `http2`: HTTP/2 connection engine; combined with `tls` it enables ALPN h2.

The feature combination matrix must compile and be tested: default, `tls`,
`http2`, and `tls,http2`.

### Public API (working shape)

The exact names are for ADR review. The intended shape is additive; the
existing `App::bind`, the lower-level `serve` entry points, and the public
`ServerConfig` fields remain valid.

```rust
let transport = TransportConfig::new()
    .tls(TlsConfig::from_pem_files("cert.pem", "key.pem")?)
    .http2(Http2Config::default());

let (server, handle) = app
    .bind_transport("0.0.0.0:443", ServerConfig::default(), transport)
    .await?;
```

- `TransportConfig::new()` without TLS/HTTP2 means plain HTTP/1.1 and matches
  the existing `bind` behavior.
- TLS without HTTP/2 serves HTTP/1.1 over TLS.
- HTTP/2 without TLS is h2c prior knowledge on that listener.
- TLS plus HTTP/2 negotiates h2 via ALPN, with HTTP/1.1 fallback.
- `TlsConfig` has a PEM-file/PEM-content convenience constructor; an advanced
  constructor takes an `Arc<rustls::ServerConfig>` as the escape hatch for
  advanced SNI/mTLS configuration. Keldstone's convenience API remains
  single-certificate and does not interpret those advanced policies.
- Certificate loading errors must fail before accepting connections.
- `bind` and the lower-level engine `serve` remain source-compatible.

### HTTP/2 request and response mapping

HTTP/2 pseudo-headers and frames are translated into the same semantic
`Request`/`Response` types used by HTTP/1.1:

- `:method`, `:scheme`, `:authority`, and `:path` map to the request head;
  invalid combinations, CONNECT, extended CONNECT, and unsupported schemes
  are rejected rather than silently routed.
- H2 request headers are copied into an owned per-stream request representation
  with the same case-insensitive lookup and header-count behavior. The
  HTTP/1.1 borrowed-wire representation does not change.
- Request bodies are buffered up to the configured body limit; no handler runs
  until the request body is complete.
- `Version::Http2` is added to the semantic version type **under the `http2`
  feature**. H2/TLS requests report `Version::Http2` and `Scheme::Https`; h2c
  reports `Version::Http2` and `Scheme::Http`. The default feature set keeps
  the existing `Version` surface unchanged; downstream exhaustive matches
  need a wildcard only when they opt into `http2`. A future breaking release
  can make the enum non-exhaustive for further protocols.
- Response status, body modes, `HEAD`, 204/304, content length, date, and
  streaming bodies follow the semantic response rules. The H2 writer strips
  forbidden connection-specific fields (`connection`, `keep-alive`,
  `proxy-connection`, `transfer-encoding`, `upgrade`, and disallowed `te`)
  and rejects status/body combinations that HTTP/2 cannot encode.
- Streaming response errors reset the affected stream rather than treating the
  whole HTTP/1.1 connection as unusable; this intentional protocol difference
  must be documented.
- Server push is not exposed. Request trailers are drained and ignored;
  response trailers remain unavailable.

### Limits, concurrency, timeouts, and memory

HTTP/2 multiplexing invalidates the H1 assumption that one connection has at
most one in-flight request. M6 must define and test:

- per-connection `SETTINGS_MAX_CONCURRENT_STREAMS`;
- a bounded global in-flight stream/request limit, or an equivalent
  connection/body-memory budget;
- per-request header and body limits using the existing configured limits;
- header-list, frame, window, and send-buffer settings exposed to `h2`;
- a documented upper bound for buffered request bodies (especially at high
  stream counts);
- H2-specific header cutoff, body-read, write, and idle deadlines, with
  explicit mapping from the existing timeout configuration;
- backpressure from response streams through the `h2` send window;
- graceful shutdown via GOAWAY plus the existing grace deadline; and
- no slow TLS handshake, slow stream body, or unbounded header/body buffering
  can consume resources indefinitely.

Provisional safety-first defaults (to be confirmed in the M6.0 spike and
recorded in the ADR):

- `max_concurrent_streams` per connection: **32**, configurable upward.
  This is deliberately below typical HTTP/2 tuning and the `h2` crate's
  performance-oriented recommendation of 100.
- Global in-flight HTTP/2 streams: **256**, enforced by a semaphore. Excess
  streams are not buffered; they are reset as retryable `REFUSED_STREAM` or
  refused before body processing. This is a safety limit, not a throughput
  target.
- Existing request-body/header limits remain in force. With the global limit,
  worst-case concurrent H2 request-body buffering is bounded at 256 × the
  configured maximum body size (256 MiB with today's 1 MiB default).
- H2 frame/window/send-buffer settings use safe defaults until profiling
  justifies changing them. All defaults are configuration, not API shape, so
  later tuning does not require a breaking release.

The M6.0 spike should produce a concrete timeout and limit mapping table before
the H2 API is frozen.

### TLS policy

- TLS 1.2 and TLS 1.3 only; no TLS 1.0/1.1.
- Use rustls safe defaults; no custom cipher suite policy until a concrete
  deployment requirement justifies one.
- Server certificate chain and private key are loaded at startup; no key
  contents in logs or errors.
- The convenience path supports one certificate. The `tls` feature exposes an
  `Arc<rustls::ServerConfig>` constructor as the escape hatch for SNI/mTLS;
  dynamic reload remains deferred and documented.
- ALPN selection: `h2` preferred when both protocols are enabled, otherwise
  `http/1.1`; clients that cannot negotiate a configured protocol fail the
  handshake rather than silently downgrading to an unintended protocol.

### Compatibility and release policy

- The default feature set keeps the HTTP/1.1 API, behavior, and allocation
  budgets unchanged. M6 does not propose a Rust major release.
- `tls` and `http2` are opt-in features. Enabling `http2` exposes the
  `Version::Http2` variant; downstream exhaustive matches need a wildcard.
  This is the recorded opt-in compatibility exception.
- The Node adapter, `keldstone-client`, and generated client surfaces keep their
  existing versions and compatibility. M6 does not add Node transport or
  change TypeScript APIs.
- A future major release can make protocol-version enums non-exhaustive and
  remove this exception; that cleanup is not part of M6.

## Work plan

### M6.0 — Decision records, requirements, and spike (complete)

Deliverables:

- ADR for the TLS and HTTP/2 implementation foundations (`rustls`, `h2`,
  ownership boundary, and dependency policy): ADR 0011.
- ADR or section for the additive transport API and the feature-gated
  compatibility exception: ADR 0012.
- `docs/http2-requirements.md` draft covering RFC 9113 scope and exclusions.
- A time-boxed spike that serves one HTTP/1.1-over-TLS route and one h2/TLS
  route through the existing `Service` seam: `transport_spike` tests.
- A written timeout/limit mapping and a list of API names that survived the
  spike: ADR 0012.

Outcome (met): the backend choice, public API names, timeout/limit defaults,
and crypto provider are settled; the spike validates the integration. The
scope decisions in this document are recorded above.

### M6.1 — Transport seam and HTTP/1.1 over TLS (complete)

Deliverables:

- Generic internal connection-handler routing while preserving cleartext
  HTTP/1.1 behavior.
- `tls` feature, `TlsConfig`, handshake timeout, TLS listener/transport mode,
  and `Scheme::Https` request handling.
- Certificate/key load failure tests and TLS integration tests.
- H1 allocation/performance regression checks.

Outcome (met): HTTP/1.1 over TLS passes route, limit, timeout, streaming,
half-close, and shutdown coverage in addition to TLS handshake, TLS 1.2/1.3,
ALPN, certificate-loading, and untrusted-client cases. Allocation and H1
regression tests remain green.

### M6.2 — HTTP/2 over TLS and prior-knowledge h2c (complete)

Deliverables:

- `http2` feature and `Http2Config`.
- `h2` connection loop, ALPN dispatch, stream task lifecycle, and request/
  response translation.
- Bounded concurrency/body memory, per-stream deadlines, backpressure,
  cancellation/error mapping, and GOAWAY graceful shutdown.
- Reference-route tests through the typed framework and raw routes.
- h2c prior-knowledge mode (confirmed in scope; no HTTP/1.1 Upgrade).
- Conformance/interoperability tests (at minimum an `h2` client plus a pinned
  `h2spec` job if it proves stable in CI).

Exit criteria: HTTP/2 routes behave identically to HTTP/1.1 for application
semantics; configured limits/timeouts/shutdown are enforced; the full
conformance suite for the documented scope passes.

### M6.3 — Hardening, docs, and release (complete)

Deliverables:

- Feature-matrix CI: default, `tls`, `http2`, `tls,http2`, all-features;
  clippy, tests, docs, and fuzz feature compilation.
- New request/response conversion or header-validation fuzz coverage where it
  adds value beyond upstream h2/rustls fuzzing.
- README, framework guide, TLS/HTTP2 usage examples, changelog, and a
  limitations page.
- Update README/status statements for the feature-gated release without
  changing Node or TypeScript package versions.

Exit criteria: documented release checks pass, H1 cleartext remains
unchanged, and no unqualified HTTPS/HTTP2 performance claim is published.

### M6.4 — Performance measurement (baselines/protocol complete; dedicated-host run pending)

Add hyper+rustls/h2 and Keldstone+rustls/h2 benchmark baselines and a new
pre-registered performance protocol. Do not reuse the H1 cleartext protocol
unchanged for HTTP/2. The baselines and protocol are complete; executing the
dedicated-host gate remains pending while the existing dedicated-host gate is
paused.

### Follow-up outside M6: Node adapter transport (complete)

Node TLS (`https`) and HTTP/2 (`http2`) are Node-native work behind the
existing TypeScript API, with their own tests and pre-registered performance
gates. The generated client already uses `fetch` and works with HTTPS/HTTP2
without a new client transport layer. See
[ADR 0013](adr/0013-node-adapter-tls-http2.md).

Outcome: `keldstone-node` 0.2.0 exposes `https` and `http2` options for HTTPS,
secure HTTP/2 with HTTP/1.1 fallback, and prior-knowledge h2c. Transport tests
and HTTPS/HTTP2 benchmark baselines are in place; the dedicated-host Node
gates are registered but not yet run.

## Verification matrix

### Automated tests

- TLS: valid/invalid certificate chains, certificate/key mismatch, TLS
  1.2/1.3 negotiation, ALPN h2/h1 selection, handshake timeout, failed
  handshake cleanup, certificate reload not promised.
- HTTP/1.1 over TLS: existing request/response/limit/timeout/half-close tests
  using a TLS stream, including `Scheme::Https`.
- HTTP/2: GET/POST/echo/streaming, concurrent streams, flow-control
  backpressure, body-size limits, header-limit/field validation,
  CONNECT/upgrade rejection, RST_STREAM and GOAWAY, graceful shutdown,
  client disconnect while a stream is active, and protocol errors.
- Framework: typed routes, raw routes, middleware/built-ins, handler timeout,
  panic response, and HEAD/204 behavior over H1-TLS and H2.
- Regression: full existing HTTP/1.1 suite, fuzz target compilation, and the
  typed static-GET allocation budget.

### CI additions

```sh
cargo test --workspace
cargo test --workspace --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo doc --workspace --no-deps --all-features
cargo test -p keldstone-http --features tls
cargo test -p keldstone-http --features http2
cargo test -p keldstone-http --features tls,http2
cargo test -p keldstone --features tls
cargo test -p keldstone --features http2
cargo test -p keldstone --features tls,http2
cargo check -p keldstone-http --features fuzz
cargo check -p keldstone-http --features fuzz,http2
cargo check --manifest-path fuzz/Cargo.toml --bins
bash scripts/h2spec.sh
```

The existing requirements-matrix check and Node client/adapter jobs remain
unchanged. The pinned strict h2spec 2.6.0 job is part of CI.

### Performance checks

- Confirm the H1 cleartext allocation budget and existing H1 behavior are
  unchanged.
- Add TLS/H2 benchmark servers and pre-register the new comparison protocol
  before making any performance claim. The current performance protocol's
  H1 gate remains in force for H1.

## Risks and mitigations

| Risk | Mitigation |
|---|---|
| HTTP/2 concurrency causes unbounded buffering or task growth | Explicit stream/in-flight/body budgets; per-stream limits; cap queued/reset streams; tests at limits |
| Timeout and shutdown behavior differs from H1 | Write a mapping table in M6.0; apply deadlines per stream and GOAWAY for shutdown; test both protocols |
| Header/target semantics drift between H1 and H2 | Shared semantic request/response types; explicit pseudo-header validation and response-header sanitization; cross-protocol route tests |
| Adding `Version::Http2` breaks exhaustive matches | Keep the variant behind `http2`, document the opt-in compatibility exception, and defer making `Version` non-exhaustive to a future major |
| TLS operational requirements expand scope | Start with the single-cert convenience API and an accepted advanced rustls escape hatch; defer reload/SNI/mTLS support |
| Dependency/CI feature combinations break | Enforce feature-matrix builds and tests in CI |
| No dedicated host for performance claims | Keep performance work on a separate track; report functional completion without parity claims |
| Node adapter expectations diverge from Rust native transport | Document Node limitations explicitly, leave Node/TS packages unchanged, and track Node transport separately |

## M6.0 settled design details

- The transport API shape is settled in ADR 0012:
  `TransportConfig`/`TlsConfig`/`Http2Config`, `bind_transport`, and the
  lower-level `serve_transport`.
- The rustls crypto provider is AWS-LC-RS through rustls's default feature set.
- HTTP/2 safety defaults are 32 concurrent streams per connection and 256
  in-flight requests per bound server, with the existing 1 MiB body limit.
- h2c is configured as a prior-knowledge listener by combining
  `TransportConfig` with HTTP/2 but no TLS.
- CI will run the feature-enabled spike with:

  ```sh
  cargo test -p keldstone-http --features tls,http2
  ```

  The pinned h2spec 2.6.0 job is now part of CI and passes all in-scope tests.

## Next step: dedicated-host performance runs

M6.0–M6.3 functional and hardening scope is complete, the M6.4 baselines and
pre-registered protocol are in place, and the Node TLS/HTTP2 follow-up is
complete. The remaining performance work is a dedicated-host execution of the
registered TLS/HTTP2 gates (and the still-uncertified H1 gate); no
optimization/fallback pass is authorized until a reproducible result exists.
