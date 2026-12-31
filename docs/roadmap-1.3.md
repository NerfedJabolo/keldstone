# Keldstone 1.3.0 release roadmap

- Status: 1.3.0 released 2026-12-31 (48 Rust crates at 1.3.0;
  `keldstone-client` remains 1.1.0 on npm)
- Scope: 1.2.0 consumer feedback and verification gates; no new publishable
  crates
- MSRV: Rust 1.95
- Positioning: make the 1.2 feature set reliable to release and adopt without
  expanding the product surface

## Consumer feedback

- `keldstone-client-gen` accepts nullable query/header parameters, validates
  nullable path parameters as errors, and exposes `GenerationOptions` plus
  `--skip-unsupported` for mixed OpenAPI/manifest documents.
- `keldstone add` inserts new dependencies inside the battery marker region and
  preserves CRLF and decoy-marker cases.
- `keldstone-sqlx::Page<T>` derives `Deserialize`.
- `keldstone-jobs` provides clock-aware transactional enqueue and outbox
  helpers with a shared `JobClient::clock()`.
- Discoverability docs cover `FilterField::with_operators`, panel
  `TestServer` testing, and the panel CSRF metadata fields.

## Verification

- A 2020/2040 `ManualClock` epoch matrix covers sessions, idempotency, signed
  storage, cache/response cache, jobs, leases, webhooks, and transactional
  enqueue.
- The contract-safety sweep covers manifest v2–v6, a combined exportable-router
  app, and TypeScript manifest snapshots, with explicit allowlists for known
  lowering gaps.
- Middleware placement matrices cover core and companion app/group/root-group/
  route scopes, with source-scan-backed registries.
- Fuzz targets cover multipart parsing, crypto tokens, URL policy, and path
  normalization in addition to the existing protocol targets.
- The packaged consumer suite builds three real application fixtures against
  unpacked `.crate` artifacts, including a PostgreSQL+Redis fixture and a
  generated TypeScript client exercised against the Rust server.
- Release-mode starter builds, CLI option handling, and shutdown/write-timeout
  abuse checks are part of the release gates.

## Compatibility

- 48 Rust crates at 1.3.0; no new crate names. `keldstone-client` remains
  1.1.0 and `keldstone-node` remains `0.3.0-experimental.0`.
- The SemVer baseline is 1.2.0. All public additions are backward-compatible;
  nullable query/header parameters and `--skip-unsupported` are the main
  client-generator changes.
- Existing SQL transaction enqueue helpers keep their system-clock defaults;
  the new `*_with_clock` helpers are additive.
