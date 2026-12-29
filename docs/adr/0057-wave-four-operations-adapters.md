# 0057. Wave-four operations adapters and gated bets

- Status: Accepted
- Date: 2026-12-28

## Decisions

- Add optional `uds` and `systemd` features to Keldstone and the HTTP engine.
  Unix-domain listeners support explicit BIND permissions, filesystem address
  reporting, graceful shutdown, and inode-checked cleanup; systemd activation
  uses the safe `listenfd` crate for inherited TCP and Unix listeners. HTTP/3
  remains TCP/UDP-only and is rejected on UDS.
- Add a production `in-process` feature sharing the buffered request builder
  with tests, exposing `App::invoke`/`InProcessClient` without the `testing`
  gate. It is explicitly not TCP/HTTP transport.
- Add `keldstone-lambda` for buffered API Gateway v1/v2 Lambda events using the
  production in-process adapter, with body/header limits, base64 handling,
  safe error mapping, and no AWS runtime dependency.
- Add `keldstone-orgs` with organizations, memberships, owner/admin/member
  roles, hashed single-use expiring invitations, active organization
  selection, memory/SQLx stores, optional audit, role guards, and an explicit
  tenancy resolver. It never sets RLS claims automatically.
- Add typed binary WebSocket codec routes behind `websocket-binary`
  (`websocket` + `messagepack`): a codec trait, JSON/MessagePack codecs,
  bounded messages, raw-byte session methods, and additive manifest/OpenAPI/
  AsyncAPI metadata. Existing JSON typed and raw managed session APIs remain
  unchanged.
- Add `keldstone-client-gen`, a Rust-native generator and CLI for manifest v6
  and OpenAPI 3.1 buffered JSON operations targeting `keldstone-http-client`,
  with `--check` and compile/runtime tests. Multipart, streaming, WebSockets,
  and server generation remain deferred; the TypeScript/OpenAPI workflow is
  unchanged.

## Boundaries

systemd activation supports stream listeners only (no UDP/HTTP3); direct UDS
binding paths are not silently removed. Lambda adapter supports buffered
HTTP API v2/REST proxy v1 events only. Organizations are not a billing/SSO/
SCIM suite and last-owner checks are service-level snapshots. Binary codec
routes use the uncompressed managed session; generated TypeScript clients
remain JSON-only. Rust client generation supports JSON buffered operations and
does not replace the TypeScript generator.
