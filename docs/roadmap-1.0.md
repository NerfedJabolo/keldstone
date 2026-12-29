# Keldstone 1.0.0 release roadmap

- Status: 1.0.0 release scope complete; post-1.0 follow-ups tracked below
- Baseline: first public 1.0 release (no prior crates.io baseline)
- MSRV: Rust 1.95 unless a security fix or unavoidable dependency requires
  raising it, with a written rationale.
- Positioning: production depth and enterprise strengthening, with optional
  gated bets.

This release completes the production-depth and enterprise roadmap before the
first stable publication. The published 1.0 API set becomes the compatibility
baseline for later minor releases. The core default dependency graph stays
lean; new capabilities remain opt-in features or companion crates.

## Progress

- Phase 0: SQLx 0.9.1 and SeaORM 2.0.4 upgrade complete; bundled SQLite
  advisory cleared; release order/check/SemVer/release workflows and
  SBOM/checksum scripts added; stale limitation text refreshed.
- Enterprise identity: first OIDC SSO slice (`keldstone-auth-sso`) and SCIM 2.0
  server slice (`keldstone-scim`) implemented and verified; organization rename,
  deletion (with a deletion-guard hook for companion SSO/SCIM state), and
  ownership transfer implemented in `keldstone-orgs`.
- Production reliability: `keldstone-sqlx` idempotency store added with fixed
  table helpers and SQLite/PostgreSQL/MySQL support.
- Enterprise auth: TOTP encryption key ring with versioned key IDs,
  rotation/rewrap support, legacy compatibility, and SQLx migration helpers.
- Enterprise observability/compliance: audit query, keyset pagination,
  age/count retention, and bounded JSONL/CSV export APIs with SQLx helpers.
- Production reliability: webhook terminal-delivery retention/purge, dead-letter
  redelivery with preserved history, owner-scoped admin helpers, and audit
  hooks, plus optional AES-256-GCM signing-secret encryption with key-ring
  rotation/rewrap and legacy migration.
- Production reliability: opt-in jobs wakeup hints (memory and PostgreSQL,
  polling fallback) and a read-only SQLx migration startup drift guard.
- Enterprise auth: passwordless email step-up with single-use,
  session/user-bound tokens and additive service/route APIs.
- Protocol/runtime: opt-in `permessage-deflate` on managed and typed WebSocket
  routes with message/frame limits and uncompressed fallback.
- Gated bet: first multi-language client target — Python client generation via
  `keldstone-client-gen --language python` — implemented for the buffered JSON
  subset, with Rust remaining the default.
- Observability: panel request-timeline view and optional Prometheus metrics
  view/endpoint via `Panel::with_metrics`; no distributed trace store.
- Observability: opt-in SQLx statement/slow-query logging configuration in
  `keldstone-sqlx` with disabled-by-default levels and explicit SQL-text
  retention/redaction guidance; no automatic SQLx query span injection.
- Deferred to post-1.0 by product decision: cache/lease/lockout depth,
  automatic SQLx query spans, standalone panel hosting, HTTP/2 streaming
  trailers and peer cancellation, HTTP/3 conformance, optional Node parity,
  and further gated bets.

## Must-ship tracks

### Trust and release baseline

- SQLx 0.9 migration and removal of the bundled SQLite advisory.
- Resolve advisory-bearing dependencies where upstream fixes exist
  (`openidconnect`/`rsa`, `chrono`/`cron`/`oauth2`); document any remaining
  time-bounded exceptions.
- SemVer baseline workflow ready for post-1.0 releases (pre-publication mode
  skips until 1.0.0 exists on crates.io).
- Ordered release automation, publish dry-runs, SBOM/checksum/provenance.
- Current rustdoc/API publication and stale-documentation cleanup.

### Production reliability

- Jobs: database wakeups/notify, queue-level concurrency/rate controls,
  deterministic transaction-helper clocks.
- Webhooks: admin/redelivery API, retention/purge, encrypted secret storage,
  DNS-pinning/redirect revalidation.
- SQLx: idempotency store, migration drift/startup guard, tenant/RLS policy
  helpers.
- Cache/leases: Redis Cluster strategy or explicit limits, distributed
  singleflight semantics, stronger fencing examples.
- Shared Redis/Postgres lockout store for multi-instance deployments.

### Enterprise identity, tenancy, and observability

- **Must-have:** OIDC SSO and SCIM-style user/group provisioning.
- Organization rename/delete/ownership transfer (implemented in `keldstone-orgs`).
- Passwordless step-up policies.
- TOTP key rotation/versioning and recovery-code policy.
- Audit retention, export, and admin queries.
- SQLx query spans, safer database telemetry, redaction controls.
- Panel trace/metrics views and optional request-log persistence hooks.
- Standalone `keldstone panel` hosting when securable and opt-in.

SAML remains optional for 1.0 unless a concrete provider requirement appears.

### Protocol/runtime correctness

- Typed WebSocket codec support for `websocket-deflate`.
- HTTP/2 streaming request trailers and peer-FIN cancellation.
- HTTP/3 conformance passes and 0-RTT hardening; WebTransport remains a
  separate decision.
- Dedicated-host performance certification as evidence, not a release gate.

## Parallel track: Node parity

- Run dedicated-host JSON/TLS/HTTP2 gates when hardware is available.
- Promote `keldstone-node` to 1.0 only if those gates pass; otherwise keep the
  experimental channel and improve parity without a 1.0 claim.
- Continue optional native-transport preview work where it does not destabilize
  the pure TypeScript adapter.

Node 1.0 is not a hard gate for Keldstone 1.0.0.

## Gated bets

The first Python target shipped in 1.0.0. The remaining gated bets are
post-1.0 candidates and must not delay the release:

1. WASM route execution (sandboxed extension handlers, bounded memory/fuel,
   explicit ABI, no filesystem/network).
2. Multi-language clients after Python: Go first, then Java/Kotlin and C#/.NET
   if capacity permits. Buffered JSON first, generated compile/runtime tests.
3. Durable workflow/saga crate over jobs/outbox; the largest bet and may slide
   to a later release.
4. A remote flag/config control plane is not planned for 1.0.

## Release gates

- Public API compatibility checks are wired; SemVer checks activate once 1.0.0
  is published as the baseline.
- MSRV 1.95 remains green, or a documented exception is approved.
- Production and enterprise items have tests and docs.
- No new core default dependencies; all new capabilities are opt-in.
- Gated bets can be dropped from 1.0.0 without delaying the release.
- Node 1.0 is reported only after dedicated-host evidence.
