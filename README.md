# Rustify

Rustify is a Rust-first backend HTTP framework. It is being built around a
custom HTTP/1.1 engine on Tokio, typed route contracts for Rust handlers, and
an optional TypeScript path: generated typed clients, followed by a Node.js
adapter for TypeScript-only servers.

The M0 foundations, the M1 HTTP/1.1 engine, the M2 typed Rust framework core,
and the M3 generated TypeScript client are implemented. The in-house engine is
retained after a host-limited viability check; the final parity gate is an M4
requirement. Milestone M4 hardening is next. Nothing is a released API yet,
and crate and package versions do not imply compatibility.

## Direction

- **Rust first.** The server, router, contracts, validation, and protocol
  engine live in Rust. The Node adapter is optional and lives outside the
  core's dependency graph.
- **Performance is a requirement, not a slogan.** Framework overhead is
  measured against recorded baselines. Allocation budgets and load benchmarks
  are part of the delivery gates.
- **Implementations are replaceable.** The in-house engine, zero-copy paths,
  and Node bridge are bets. If a bet does not pay off after a bounded
  optimization pass, the fallback policy replaces the bottleneck with a
  proven foundation instead of extending effort indefinitely.
- **HTTP/1.1 cleartext first.** HTTP/2 and TLS come after the Rust and
  TypeScript milestones. First-release deployments are expected behind a
  TLS-terminating proxy.

## Documents

- [ADR 0001: Engine boundary and fallback](docs/adr/0001-engine-boundary.md)
- [ADR 0002: Contract, schema, and error model](docs/adr/0002-contracts.md)
- [ADR 0003: Connection and buffer model](docs/adr/0003-connection-model.md)
- [ADR 0004: Performance gates and fallback policy](docs/adr/0004-performance-fallbacks.md)
- [ADR 0005: Node adapter boundary](docs/adr/0005-node-adapter.md)
- [ADR 0006: Peer disconnect, half-close, and handler cancellation](docs/adr/0006-peer-disconnect.md)
- [ADR 0007: Schema metadata lowering and the TypeScript client](docs/adr/0007-schema-metadata-and-client.md)
- [HTTP/1.1 requirements matrix](docs/http11-requirements.md)
- [Rust framework guide](docs/framework.md)
- [Typed TypeScript client guide](docs/client.md)
- [Benchmarks](benchmarks/README.md)
- [M1 engine gate report](benchmarks/results/2026-12-25-m1-engine-gate.md)

## Workspace

| Path | Purpose |
|---|---|
| `crates/rustify-http` | HTTP/1.1 parser, connection engine, limits, and raw dispatch |
| `crates/rustify-core` | Router, typed input contracts, validation, and Problem Details |
| `crates/rustify` | Public facade: context, guards/layers, handlers, and server lifecycle |
| `crates/rustify-derive` | Input contract decode and schema metadata derive |
| `packages/client` | `rustify-client` fetch runtime and `rustify-client-gen` TypeScript generator |
| `benchmarks` | Baseline servers and benchmark tooling |
| `docs` | ADRs, protocol scope, and recorded results |

## Development

`rust-toolchain.toml` selects the current stable toolchain. CI pins the
versions used for recorded checks and benchmarks.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

pnpm install
pnpm --filter rustify-client test
pnpm --filter rustify-client test:e2e
```

HTTP/1.1 conformance and performance work is tracked in
[docs/http11-requirements.md](docs/http11-requirements.md) and
[benchmarks/README.md](benchmarks/README.md).
