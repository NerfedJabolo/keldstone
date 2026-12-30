# ADR 0060: 1.1.0 verification gates

- Status: accepted; implemented for 1.1.0
- Date: 2026-12-30

## Context

1.1.0 adds a security-sensitive SAML provider, new contract formats, protocol
cancellation, SSRF pinning, and multi-instance controls. Existing release gates
remain mandatory, but the release also needs recurring coverage for the
specific failure modes that motivated 1.1.0.

## Decision

Keep `scripts/release-check.sh` as the pre-release gate: formatting, workspace
tests with all features, clippy with warnings denied, MSRV 1.95, cargo-deny,
package manifests for every publishable crate, and SemVer checks against the
published 1.0.1 baseline. Starter smoke tests, protocol conformance, generated
client tests, SQLx driver checks, and the Node contract parser remain required
CI/release checks.

Add recurring coverage for:

- **Contract safety:** the nonpublished `keldstone-docs-examples` harness
  discovers public `*Router` types, checks route catalogs, manifest v6,
  OpenAPI, AsyncAPI, and client generation, and keeps a reviewed route
  inventory. Known untyped/raw/unsupported contract gaps are recorded rather
  than silently accepted.
- **Determinism:** stateful public services use the injected `Clock`; new tests
  use `ManualClock` with boundary and rollback cases. Internal monotonic,
  protocol, entropy, and file-system time uses remain documented exceptions.
- **SAML:** offline signed-response fixtures, response/assertion signature
  modes, unsigned/malformed/oversized/wrong-issuer/audience/recipient/expiry/
  replay/state/domain/NameID tests, memory/SQLite store parity, and audit
  redaction. Metadata is trusted out of band; no live IdP is used in CI.
- **Protocol and outbound:** HTTP/2 reset cancellation, HTTP/3 active-stream
  cancellation, trailer regressions, DNS rebinding, redirect revalidation,
  credential stripping, and explicit local failure paths.
- **Multi-instance:** shared Redis lockout, distributed cache singleflight,
  lease fencing/ownership checks, and queue-level limits with live-service
  env-gated tests.
- **Database observability:** safe SQLx span fields, redaction checks, pool
  readiness, and SQLite/Postgres/MySQL compile coverage.

The SAML library is pinned to `samael` 0.1.0 with `sp` only. Its metadata,
signature, protocol, and timing behavior is covered by Keldstone tests; an
external IdP or protocol-conformance run with real IdP metadata/signatures is
a deployment validation step, not a Keldstone CI dependency.

## Consequences

- Dedicated-host performance testing and throughput/p99 claims are explicitly
  outside 1.1.0.
- Redis Cluster/Sentinel remains unsupported and is not implied by the shared
  standalone Redis APIs.
- The full API compatibility gate remains blocking for every existing crate;
  the new SAML crate has no crates.io baseline yet.
