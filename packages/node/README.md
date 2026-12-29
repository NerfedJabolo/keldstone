# keldstone-node

Experimental npm channel: version `0.3.0-experimental.0`. Node-native application
and contract parity are implemented, but dedicated-host performance
certification is deferred and no performance claim is made; 1.0 promotion is
pending that certification. The optional native transport remains a preview.

Node.js adapter for Keldstone. TypeScript-only applications get Keldstone's route
patterns, Standard Schema validation, JSON/XML/YAML/MessagePack body support,
response helpers, and Problem Details
conventions on Node's built-in HTTP, HTTPS, and HTTP/2 servers. The shipped
adapter is pure
TypeScript/JavaScript and does not load a native addon or the Rust engine.

```ts
import { createServer, json } from "keldstone-node";

const server = createServer();
server.get("/users/{id}", (ctx) => json({ id: ctx.params.id }));

const info = await server.listen({ port: 3000 });
console.log(`listening on ${info.address}`);
```

Routes use Keldstone patterns (`{id}` and trailing `{*path}`), not Express
`:`-style parameters. The route table freezes once `listen()` starts. Request
bodies are buffered (16 MiB limit by default, configurable with
`bodyLimitBytes`); handlers receive a typed context with lazy `headers` and
`signal` properties. Handlers may be synchronous or asynchronous.

Route groups and ordered application/group/route middleware are available
through `server.group()` and `server.use()`/`group.use()`. Middleware, guards,
and handlers share `ctx.locals`; guards run after validation. `withHeaders()`
adds headers to a returned response, and `requestId` accepts or generates a
request id exposed as `ctx.requestId`. See the
[Node adapter guide](../../docs/node-adapter.md#route-groups-middleware-guards-and-locals).

Raw routes use `server.raw("POST", "/path", handler)` or `group.raw(...)`;
their context exposes buffered bytes as `ctx.body` without JSON parsing.
`server.fallback` and `server.methodNotAllowed` register app-wide raw handlers,
with the computed method list available as `ctx.allowed` for 405 responses.
`server.status(code, handler)` replaces the final response for one status after
routing, fallback, timeout, and error handling. Typed routes parse URL-encoded
form bodies and expose parsed request cookies as `ctx.cookies`; raw routes keep
the original body bytes. Standard Schema validators can also validate `headers`
and `cookies`, with validated values replacing the handler's context properties.
Multipart text fields become `ctx.body` and file parts are exposed as
`UploadedFile` values in `ctx.files`, with streamed parsing, configurable size
limits, and incremental spooling.
Raw routes can opt into `ctx.bodyStream` with server and route
`streamRequestBodies: true`; typed routes remain buffered. `stream(asyncIterable)`
returns a backpressured streaming response over HTTP/1.1 and HTTP/2; `sse(events)`
adds framing, headers, optional keep-alives, and replay-log helpers. Routes can
declare `consumes`/`produces` media constraints; `ctx.accepted` provides lazy
Accept negotiation and produces add `Vary: Accept`. Buffered and opt-in
streaming response compression plus bounded buffered and streaming request
decompression (including decoded-before-middleware buffered, fallback, and raw
streaming routes) are available through the `compression` and
`requestDecompression` server options. `AcmeProvisioner` and
`ACME_HTTP01_ROUTE` add HTTP-01 certificate provisioning with account reuse and
TLS install callbacks. The `keldstone-node` CLI scaffolds `api`, `web`, and
`full` projects, prints route tables, validates OpenAPI 3.1, and delegates
client generation. App-wide `cors` and
`securityHeaders` options handle preflights, origin policies, and secure response
headers. `trustedProxies` honors `Forwarded` and `X-Forwarded-*` only from trusted
peers and exposes `ctx.clientIp`, `ctx.peerIp`, and `ctx.scheme`. `serveStatic`
mounts streaming static files with validators, byte ranges, precompressed
variants, SPA fallback, and optional directory listings. The `cookies` option
enables `ctx.cookieJar` with plain, signed, and AES-GCM private cookies and key
rotation. The `sessions` option adds lazy server-side sessions with in-memory,
SQL-backed, or Redis-backed stores, sliding TTLs, and signing-key rotation;
`csrf` and `flash` build on those
sessions. `websocket(path, handler, options)` adds HTTP/1.1 and HTTP/2
extended-CONNECT WebSocket routes with subprotocol selection,
permessage-deflate, heartbeats, idle timeouts, upgrade middleware, and
session/cookie context. Per-route
`bodyLimitBytes` and optional cooperative `ctx.cancellation` tokens are available;
`concurrencyLimit`, `timeout`, and `bodyLimit` middleware mirror the Rust request
limits. `rateLimit` policies support fixed, sliding-window, and token-bucket accounting
with response headers and custom stores. `serveLiveness`, `serveReadiness`, and
`Health` add readiness endpoints, while `Metrics` records route-template request
metrics and serves Prometheus text. `ctx.auth` parses Bearer, Basic, and API-key
credentials; `Principal` with authorization guards enforces roles/scopes; and
`JwtVerifier`, `oidcJwtVerifier`, and `jwtAuthentication` validate JWTs, JWKS,
and OIDC ID tokens; `PasswordHasher` provides Argon2id PHC hashing and
`CasbinAuthorizer`/`casbinGuard` adapt application-owned policy engines.
`tracing` receives final request events for logging; `withTrailers` attaches
response trailers and raw routes expose `ctx.trailers`; optional OpenTelemetry
adapters expose metrics and Rust-compatible request spans without bundling an
SDK or exporter. `responseCache` adds GET/HEAD
response caching, weak ETags, and conditional responses; `idempotency` deduplicates
requests by `Idempotency-Key` with replay, conflict, and fingerprint checks.
`TestClient`/`TestServer` provide request builders and responses over real
loopback listeners for HTTP, HTTPS, h2c, and secure HTTP/2 servers. Route
`contract` metadata exports deterministic manifest versions 1–3 and OpenAPI 3.1
documents with structured body formats, raw JSON Schema documents or the
`standardJsonSchema` helper, bounded 32-bit integer inference, security schemes,
and declared responses; `OpenApiDocs` serves
self-contained, Scalar, ReDoc, and Swagger UI viewers. Node manifests feed the
existing `keldstone-client-gen` e2e harness. The 0.5 native-engine prototype lives
in `crates/keldstone-node-native` and is opt-in via `Server.createNativeDispatcher`
and the optional `keldstone-node-native` addon package;
the prototype currently covers HTTP/1.1, native TLS, h2c, secure HTTP/2, and
opt-in streamed request and bounded streamed response handoff, with native
TLS (including SNI/wildcard via `createSniCallback`, mTLS, `ocspResponse`
stapling, and `setSecureContext`/addon certificate reload),
HTTP/2, and HTTP/3 listener options.

## TLS and HTTP/2

Pass Node's HTTPS options and optionally enable HTTP/2 through the same server
API:

```ts
import { readFile } from "node:fs/promises";
import { createServer, json } from "keldstone-node";

const server = createServer({
  https: {
    key: await readFile("key.pem"),
    cert: await readFile("cert.pem"),
  },
  http2: true,
});
server.get("/users/{id}", (ctx) => json({ id: ctx.params.id }));
await server.listen({ port: 8443 });
```

- `https` alone serves HTTPS HTTP/1.1.
- `https` plus `http2: true` serves secure HTTP/2 with ALPN `h2` and an
  HTTP/1.1 fallback.
- `http2: true` without `https` serves prior-knowledge h2c; there is no
  HTTP/1.1 Upgrade.

TLS and HTTP/2 use Node's built-in servers and OpenSSL stack. The same routes,
validation, response helpers, deadlines, and cancellation behavior apply.
HTTP/2 pseudo-headers are not exposed in `ctx.headers`.

Raw routes use `server.raw("POST", "/path", handler)` or `group.raw(...)`;
their context exposes buffered bytes as `ctx.body` without JSON parsing.
`server.fallback` and `server.methodNotAllowed` register app-wide raw handlers,
with the computed method list available as `ctx.allowed` for 405 responses.

The original M5 design used an N-API bridge. It missed the Fastify performance
gate after the bridge spike and bounded redesign; the shipped adapter uses the
Node-native fallback accepted in ADR 0010. See
[`docs/node-adapter.md`](../../docs/node-adapter.md) for the complete API,
timeouts, cancellation, error handling, gate results, and limitations.

Build and test from the repository root:

```sh
pnpm install
pnpm --filter keldstone-node test
```

Node.js 22 or later is required. CI tests Node 22 and 24. The package has no
prebuilt platform binaries or native platform packages.
