# Changelog

## Unreleased — Node adapter TLS and HTTP/2

### Added

- `rustify-node` 0.2.0 adds `https` and `http2` server options: HTTPS
  HTTP/1.1, secure HTTP/2 with HTTP/1.1 ALPN fallback, and prior-knowledge
  h2c behind the existing route, validation, response-helper, deadline, and
  cancellation API.
- Node transport tests cover HTTPS HTTP/1.1, secure HTTP/2, h2c, request bodies
  without `content-length`, pseudo-header filtering, response-header
  filtering, and option validation.
- Node HTTPS and secure HTTP/2 benchmark baselines plus pre-registered gates
  in [the TLS/HTTP2 protocol](benchmarks/tls-http2-performance-protocol.md).

### Changed

- The Node adapter uses Node's built-in HTTPS/HTTP2 servers and OpenSSL stack;
  the rejected N-API bridge remains an experimental benchmark artifact.
- `rustify-node` is now 0.2.0. The generated TypeScript client is unchanged.

### Verification

- `pnpm --filter rustify-node test` passes the HTTP, HTTPS, secure HTTP/2, and
  h2c adapter tests, including the type consumer check.
- The new transport benchmark baselines and runner are smoke-tested; no
  dedicated-host performance result or parity claim has been recorded.

## Unreleased — M6 native TLS and HTTP/2

### Added

- Optional `tls` feature with `TlsConfig`, `TransportConfig`,
  `App::bind_transport`, `Server::bind_transport`, and
  `rustify_http::serve_transport`. TLS uses rustls, TLS 1.2/1.3, ALPN, and a
  configurable 10-second handshake default.
- Optional `http2` feature with `Http2Config`, HTTP/2 over TLS with ALPN
  `h2`/`http/1.1` fallback, and prior-knowledge h2c. Defaults are 32
  concurrent streams per connection and 256 in-flight requests per listener;
  both are configurable with validated builders.
- HTTP/2 request/response mapping over the existing semantic `Service` seam,
  including buffered bodies, streaming responses with send-window
  backpressure, trailers drained and discarded, `100-continue`, CONNECT
  rejection, stream-local errors, idle close, and GOAWAY graceful shutdown.
- ADR 0011, ADR 0012, the HTTP/2 requirements matrix, and pinned h2spec 2.6.0
  CI coverage (`scripts/h2spec.sh`).
- A `http2_semantics` fuzz target covering Rustify-owned request conversion,
  header validation, and response-header sanitization, beyond upstream
  h2/rustls fuzzing.
- Runnable TLS/HTTP2 and prior-knowledge h2c framework examples under
  `crates/rustify/examples/`, plus a consolidated limitations page.
- M6.4 TLS/HTTP2 benchmark baselines (`hyper-http2-baseline`,
  `rustify-http2-engine-baseline`, `rustify-http2-framework-baseline`), the
  `run-tls-http2-baselines.sh` runner, and the pre-registered
  [TLS/HTTP2 performance protocol](benchmarks/tls-http2-performance-protocol.md).

### Changed

- HTTP/1.1 connection exits now perform a write-timeout-bounded transport
  shutdown, so TLS peers receive `close_notify` on normal, half-close, timeout,
  and error paths. Existing H1 TCP behavior and allocation budgets are
  unchanged.
- CI runs the full default/`tls`/`http2`/`tls,http2`/all-features matrix,
  all-features rustdoc, fuzz-feature and fuzz-target compilation, and the
  pinned strict h2spec job.
- For M6.0–M6.3, the Node adapter and generated TypeScript client were
  unchanged; the TLS/HTTP2 follow-up is recorded in its own changelog section
  above and the generated client remains unchanged.

### Verification

- `cargo test --workspace` and `cargo test --workspace --all-features` pass,
  including TLS and HTTP/2 engine/framework tests.
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`,
  formatting, rustdoc, fuzz-target compilation, and the HTTP/1.1 requirements
  matrix remain clean.
- A short local `http2_semantics` fuzz campaign completed without a crash
  artifact.
- h2spec 2.6.0 strict mode reports 147 tests, 146 passed, 1 skipped (disabled
  server push), 0 failed.
- TLS/HTTP2 benchmark tooling and the runner were smoke-tested; no
  dedicated-host gate result is recorded, and no TLS/HTTP2 performance claim
  is made.

### Known limitations

- The Node adapter TLS/HTTP2 support is a separate follow-up recorded above;
  the generated TypeScript client remains unchanged.
- Server push, CONNECT/extended CONNECT, HTTP/3, request-body streaming, and
  application-visible trailers remain outside the M6 HTTP/2 surface.
- A per-stream header-read timeout has no direct h2 equivalent; the accepted
  gap and its compensating header/stream/connection/idle limits are recorded
  in ADR 0012 and the HTTP/2 requirements matrix.
- No TLS/HTTP2 performance parity claim is made.
- The consolidated limitation list is in [docs/limitations.md](docs/limitations.md).

## Unreleased — M5 Node adapter

### Added

- `rustify-node` 0.1.0: TypeScript-only server API with `createServer`, route
  helpers, Standard Schema validation for params/query/body, typed contexts,
  response helpers, `HttpError`, Problem Details output, request deadlines,
  bounded in-flight handling, and client-disconnect signal cancellation.
- A TypeScript router that mirrors Rustify's static-priority, parameter,
  catch-all, backtracking, automatic HEAD, and automatic OPTIONS rules.
- Node-native adapter tests covering routing, validation, response/error
  shapes, timeouts, saturation, and disconnect cancellation. CI runs them on
  Node 22 and 24.
- Benchmark harness support for selecting reference workloads with
  `WORKLOADS`, optional per-process CPU/memory ceilings via systemd cgroups,
  per-workload warmups, paired-trial summaries, per-server CPU/RSS sampling,
  and an isolated build helper for the experimental N-API bridge.
- A typed-framework benchmark baseline (`rustify-framework-baseline`) plus
  benchmark-only engine attribution controls for timeout and connection-cap
  experiments.
- A pre-registered dedicated-host performance protocol and Phase 0 readiness
  record; the current shared host remains diagnostic-only.

### Changed

- The N-API bridge missed the Fastify reference JSON gate after the bridge
  spike and the one bounded redesign. The shipped adapter now uses the
  Node-native HTTP fallback accepted in ADR 0010, behind the same TypeScript
  API. The package no longer loads a native addon and has no prebuilt platform
  binary requirement.
- Requests and responses remain buffered; request bodies are limited to
  16 MiB. HTTP parsing, header limits, and connection behavior are Node's
  rather than the in-house Rust engine's. The Rust framework is unchanged.

### Verification

- `pnpm --filter rustify-node test` passes all adapter tests and the type
  consumer check.
- The final five-trial pinned reference JSON gate recorded 82,607 req/s and
  1.509 ms p99 for the adapter against Fastify's 69,950 req/s and 1.749 ms
  p99. A subsequent seven-trial resource-capped recheck found parity:
  71,832 vs 70,149 req/s, paired median ratio 100.3% (range 84.6%-112.0%).
  The shared development host produced large run-to-run variance; the
  [M5 gate report](benchmarks/results/2026-12-25-m5-node-adapter-gate.md)
  and [resource-capped recheck](benchmarks/results/2026-12-26-m5-node-adapter-resource-capped.md)
  record the bridge misses, fallback iterations, and that limitation.

### Known limitations

- The adapter is buffered and single-process; streaming, TLS, and HTTP/2 are
  not part of M5.
- The experimental `crates/rustify-node` bridge is not a supported shipping
  surface.

## 1.0.0 — 2026-12-25

Rust v1 hardening milestone. The Rust crates and `rustify-client` are version
1.0.0; the Node adapter remains a later milestone.

### Added

- Typed Rust route contracts, compile-time input decoding, scalar
  `min`/`max`/`min_len`/`max_len` constraints, guards, route layers, shared
  state, typed extensions, raw routes, and raw request snapshots.
- Contract manifest version 1 and the generated `rustify-client` TypeScript
  client with exact success-status handling and typed `RustifyError` errors.
- Opt-in application built-ins: request ids, CORS preflights and response
  headers, gzip for complete buffered responses, and request tracing events.
- H1 HTTP/1.1 engine with strict framing, Host validation, limits, timeouts,
  graceful shutdown, streaming responses, and allocation/conformance gates.
- Coverage-guided fuzz targets for request heads, chunked bodies, query
  decoding, and route patterns.

### Verification

- Rust workspace tests, clippy (`-D warnings`), rustfmt, and rustdoc checks
  pass; the typed static-GET allocation gate remains one allocation per
  request.
- TypeScript client tests and the Rust-server-to-generated-client end-to-end
  test pass.
- Short coverage-guided fuzz campaigns completed without a crash artifact.
- The M4 Rust v1 gate report records the available performance evidence. The
  dedicated-host throughput/p99 parity gate is not certified; the in-house
  engine was retained because the pinned CPU-cost probes did not establish a
  reliable miss, and no fallback was invoked.

### Known limitations

- Peer-FIN cancellation remains deferred; handler timeout is the v1
  cancellation mechanism (ADR 0006).
- Performance parity with hyper is not claimed until the dedicated-host gate
  is rerun.
- No route groups or user-defined application-wide middleware; no header
  extractors, request-body streaming, or wire-name renaming.
- Generated clients cover schema-bearing non-HEAD/OPTIONS routes and do not
  enforce server-side scalar constraints or validate response bodies at
  runtime.
- The Node adapter (M5) is not part of this release.
