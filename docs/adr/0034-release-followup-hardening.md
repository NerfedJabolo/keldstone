# ADR 0034: Post-1.0 release follow-up and protocol hardening

- Status: Accepted
- Date: 2026-12-26
- Scope: Packaging, contract export, streaming limits, negotiation, and integration hardening
- Related: [ADR 0018](0018-wave5-batteries-cli-and-integrations.md), [ADR 0030](0030-tls-sni-and-certificate-reload.md), [ADR 0031](0031-optional-acme-companion.md), [ADR 0032](0032-openapi-ui-presets.md)

## Context

The 1.0 workspace was functionally complete but still had release-readiness gaps:
no license metadata, starter exporters that could not emit manifest v3,
`BodyLimit` that did not bound unbounded body streams, no route-scoped
produce/consume constraints, and a few integrations whose convenience surfaces
stopped short of their documented production use cases.

## Decisions

- License the workspace as `MIT OR Apache-2.0`, add both license texts, declare
  the license, README, and Rust 1.89 MSRV in workspace-inherited package
  metadata, and version internal path dependencies so Cargo can package crates
  in dependency order. Leave repository/homepage URLs unset until a public URL
  is chosen.
- Add `--manifest-v3` to all starter exporters and to `keldstone client`. Manifest
  v2 remains the default; generated clients keep JSON/form-only support and
  continue to reject XML/YAML/MessagePack contracts as an explicit boundary.
- Add a shared byte budget to `RequestBody` that `BodyLimit` installs on streamed
  handles. Exceeding the budget produces `RequestBodyError::TooLarge`, and
  `RequestBodyError` implements `IntoResponse` so raw handlers that propagate it
  get 413/408/400 Problem Details.
- Add `.produces(...)` and `.consumes(...)` to raw and typed route builders.
  Constraints produce 406/415 responses, insert a route-scoped `Accepted`
  extension, and add `Vary: Accept`. Handlers still select among multiple
  representations; automatic multi-representation response selection is not
  introduced.
- Add mTLS convenience constructors to `TlsConfig` (static and reloader-backed)
  using the maintained rustls client-certificate verifier. Add
  `CertificateReloader` OCSP attachment/clear methods for caller-supplied DER
  responses. OCSP fetching/refresh and file watching remain deployment concerns.
- Add optional SRI and CSP-nonce builder methods to `OpenApiDocs`.
- Add `SqlxSessionStore::purge_expired`, optional `postgres`/`mysql` driver
  features, env-gated driver tests, and a CI database job.
- Add an optional custom root CA path to `AcmeConfig` and an env-gated Pebble
  integration test; add combined HTTP/2 + WebSocket permessage-deflate test
  coverage.
- Keep external-infrastructure and unrun benchmark claims explicit: no
  dedicated-host TLS/HTTP2 parity claim, no external HTTP/3 conformance claim,
  no client XML/YAML/MessagePack support, and no automatic ACME renewal.

## Consequences

- The workspace is packageable and has an explicit license/MSRV; publishing
  remains blocked only on choosing a public repository URL and completing the
  release checklist.
- Files, negotiation constraints, streamed body limits, mTLS, SRI/nonce, SQLx
  cleanup, and ACME test CA support have direct API and test coverage.
- Remaining edges stay documented rather than silently introduced: automatic
  response variant selection, client non-JSON format support, ACME automation,
  OCSP fetching/refresh and file-watching, H3 conformance, and dedicated-host
  performance evidence.
