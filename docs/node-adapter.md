# Node.js adapter

The Node.js adapter lets TypeScript-only applications use Keldstone's route,
validation, and response model. The shipped adapter runs on Node's built-in
HTTP, HTTPS, and HTTP/2 servers (`node:http`, `node:https`, `node:http2`). It is
pure TypeScript/JavaScript, requires no native addon, and does not use the Rust
engine. Rust applications continue to use the Rust framework and its in-house
engine; the two route systems are separate.

The Node adapter follows the
[Node adapter full-parity roadmap and matrix](node-parity-roadmap.md) and
[ADR 0035](adr/0035-node-adapter-full-parity-architecture.md). The optional
native-engine transport missed its 0.5 performance gate; [ADR 0036](adr/0036-node-adapter-native-transport-exception.md)
keeps it as an opt-in preview and scopes 1.0 certification to Node-native
application/contract parity. The pure-TypeScript runtime remains the shipping
default.

The M5 foundation used `node:http`. The outside-M6 follow-up adds HTTPS and
HTTP/2 behind the same API; see [ADR 0013](adr/0013-node-adapter-tls-http2.md).

The original M5 plan used an N-API bridge. The bridge missed the Fastify parity
gate after the bridge spike and the bounded redesign, so ADR 0004's fallback
policy switched the shipped adapter to a Node-native HTTP foundation. The
rejected bridge remains as an experimental benchmark artifact; see
[ADR 0010](adr/0010-node-adapter-node-native-fallback.md) and the
[M5 gate report](../benchmarks/results/2026-12-25-m5-node-adapter-gate.md).

## Quick start

```ts
import { createServer, json } from "keldstone-node";

const server = createServer();

server.get("/users/{id}", (ctx) =>
  json({ id: ctx.params.id }),
);

const info = await server.listen({ host: "127.0.0.1", port: 0 });
console.log(info.address);

await server.close();
```

`close()` stops accepting connections, terminates active WebSocket endpoints,
closes tracked HTTP/2 sessions, and waits for the listener to finish closing.

Routes use Keldstone's pattern syntax: `{name}` captures one path segment and
`{*name}` is a trailing catch-all. Express-style `:name` parameters are not
recognized. Register routes before `listen()`; registration after the server
starts throws because the route table is frozen.

The package is `keldstone-node` (version `0.3.0-experimental.0`), an ESM package
requiring Node.js 22 or later. It is pure TypeScript and has no prebuilt native
binary. This release targets the experimental npm channel: Node-native
application/contract parity is implemented, while dedicated-host performance
certification is deferred and no performance claim is made.
Build and test it with:

```sh
pnpm install
pnpm --filter keldstone-node test
```

CI runs the adapter tests on Node 22 and 24. The Rust workspace still contains
the experimental bridge crate used to record the rejected spike, but the
adapter package does not load or depend on it.

## Server API

`createServer(options?)` returns a server with:

- `get`, `post`, `put`, `patch`, `delete`, `head`, `options`, and
  `route(method, path, target)`;
- `listen({ host?, port? })`: defaults to `127.0.0.1:3000`, returns
  `{ address, host, port }`, and rejects if the server already started;
- `close()`: stops accepting connections and waits for active requests to
  finish;
- `listening`: whether the server is currently accepting connections.

Methods registered with the helpers are uppercase; `route` normalizes its
method token to uppercase. `GET` implies automatic `HEAD` and `OPTIONS`
matching, including `Allow` behavior and `OPTIONS *`. The TypeScript router
mirrors the Rust router's static-priority, parameter, backtracking, and
method-resolution rules; the M5 adapter tests cover those rules. HTTP parsing,
header limits, and connection handling are provided by Node's HTTP server.

Server options:

| Option | Default | Meaning |
|---|---|---|
| `requestTimeoutMs` | 30,000 | Deadline for a matched request; the server answers 504 and aborts `ctx.signal`. |
| `maxInFlight` | 1,024 | Maximum matched requests being handled concurrently; excess requests receive 503. |
| `onError` | none | Receives unexpected handler/validation failures. Responses stay sanitized. |
| `bodyLimitBytes` | 16 MiB | Maximum buffered request-body size. |
| `multipartLimits` | derived | Limits for multipart text/file parsing and file spooling. |
| `streamRequestBodies` | `false` | Allows marked raw routes to consume the request body as a stream. |
| `compression` | off | Buffered response compression policy (`minSize`, codecs, levels). |
| `requestDecompression` | off | Bounded decoding of encoded request bodies, including streamed raw and multipart bodies. |
| `cors` | off | CORS origins, methods, headers, credentials, and preflight max age. |
| `securityHeaders` | off | Security response headers; `true` enables secure defaults. |
| `trustedProxies` | off | Trust peer addresses/CIDRs for `Forwarded` and `X-Forwarded-*`. |
| `cookies` | off | Enable a request cookie jar plus signed/private cookie keys. |
| `sessions` | off | Enable server-side sessions with a signed cookie and store. |
| `csrf` | off | Enable session-backed CSRF protection. |
| `flash` | off | Enable session-backed one-shot flash messages. |
| `cancellation` | `false` | Enable cooperative cancellation tokens on contexts. |
| `rateLimit` | off | Apply one or more rate-limit policies before routing. |
| `metrics` | off | Record low-cardinality request metrics with a Prometheus exporter. |
| `tracing` | off | Callback receiving one final trace event per request. |
| `requestId` | off | Accept or generate a request id and add it to responses. |
| `https` | none | Node TLS options; enables HTTPS (and secure HTTP/2 with `http2: true`). |
| `http2` | `false` | Enables HTTP/2. With `https` this is secure HTTP/2 with HTTP/1.1 fallback; without `https` it is prior-knowledge h2c. |

Request bodies are buffered up to `bodyLimitBytes` (16 MiB by default); a
larger request receives 413 Problem Details. The limit applies to both
`Content-Length` and chunked bodies. Individual typed and raw routes can set
`bodyLimitBytes` to override the server-wide limit, including for streamed raw
bodies. Raw routes can opt into streaming as described below; typed routes
remain buffered.

## TLS and HTTP/2

The adapter keeps the same API across transports:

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
await server.listen({ host: "127.0.0.1", port: 8443 });
```

Transport selection is explicit:

- no `https`, `http2` false/absent: cleartext HTTP/1.1;
- `https` without `http2`: HTTPS HTTP/1.1;
- `https` with `http2: true`: secure HTTP/2, ALPN `h2`, with HTTP/1.1 ALPN
  fallback;
- `http2: true` without `https`: prior-knowledge h2c. There is no protocol
  sniffing and no HTTP/1.1 `Upgrade: h2c`.

The `https` field uses Node's HTTPS server options (re-exported as
`HttpsOptions`); the adapter does not load a Rust TLS configuration. The same
router, validation, response helpers, buffered body
limit, request deadlines, and cancellation behavior apply. HTTP/2 END_STREAM
is used to keep the bodyless fast path for GET-style requests; request bodies
without `content-length` are still read correctly. HTTP/2 pseudo-headers are
filtered out of `ctx.headers`, and HTTP/2-forbidden response fields
(`connection`, `keep-alive`, `proxy-connection`, `transfer-encoding`,
`upgrade`, `te`, `trailer`, and `http2-settings`) are not sent.

For SNI and wildcard certificates, `createSniCallback({ defaultCertificate,
certificates })` builds a Node `SNICallback` with exact names, the longest
single-label wildcard, and an optional default. mTLS uses Node's `ca`,
`requestCert`, and `rejectUnauthorized` HTTPS options, and
`server.setSecureContext(options)` rotates the Node-native TLS context for new
connections without restarting the listener. Pass `ocspResponse` as a DER
`Buffer` to staple an OCSP response on Node-native secure listeners; the native
addon exposes the equivalent `sni`, `clientCa`, `ocsp`, and reload APIs described
in the native transport section.

The same transport API is used by the pre-registered
[TLS/HTTP2 performance gates](../benchmarks/tls-http2-performance-protocol.md).
No dedicated-host comparison has been recorded yet.

## Handlers and context

A handler is a function `(ctx) => result`, or an object with `params`,
`query`, `body`, and `handler`. The context contains:

- `method`, `path`;
- `params`: decoded path values in route-pattern order;
- `query`: decoded query values; repeated keys become arrays;
- `body`: parsed JSON for `application/json` and `+json` content types,
  parsed form fields for `application/x-www-form-urlencoded`, parsed XML for
  `application/xml`, `text/xml`, and `+xml` types (single-root wrapper
  stripped), parsed YAML for `application/yaml`, `text/yaml`, and
  `application/x-yaml`, parsed MessagePack for `application/msgpack` and
  `application/x-msgpack`, otherwise a `Buffer`; an empty body is `undefined`;
- `headers`: lower-case request headers built from Node's raw header pairs
  (repeated fields become arrays), or the validator output when a `headers`
  schema is configured;
- `cookies`: parsed `Cookie` header values, or the validator output when a
  `cookies` schema is configured;
- `cookieJar`: request-scoped cookie jar when the `cookies` server option is
  enabled;
- `session`: request-scoped session when the `sessions` server option is
  enabled;
- `csrfToken`: the current CSRF token when `csrf` is enabled;
- `flash`: request-scoped flash messages when `flash` is enabled;
- `cancellation`: cooperative cancellation token when `cancellation` is enabled;
- `auth`: request-scoped Bearer, Basic, and API-key extractors;
- `principal`: verified principal set by middleware or guards;
- `files`: multipart file parts keyed by field name; empty for other content
  types;
- `locals`: a request-scoped `Map` shared with middleware and guards;
- `requestId`: the resolved request id when `requestId` is enabled;
- `signal`: an `AbortSignal` created lazily when first accessed.

Path and query decoding uses the same percent-decoding and form-query rules as
the Rust framework, implemented in TypeScript. Handler code receives
already-decoded strings. JSON and URL-encoded form parsing also happen in
TypeScript; malformed JSON produces a 400 Problem Details response with pointer
`#/body` and code `invalid_json`, malformed form encoding uses pointer
`#/body` and code `invalid_encoding`, and malformed XML, YAML, or MessagePack
uses pointer `#/body` and code `invalid_body`. XML DTD and entity declarations
are rejected without entity expansion. Repeated form fields become arrays.

Standard Schema issues are normalized: absent path/query/header/cookie values
use `missing`; repeated scalar query/header/cookie values use `duplicate`;
missing nested body properties use `invalid_value`; other validator failures use
`invalid`. Parse failures keep `invalid_encoding`, `invalid_json`, and
`invalid_body`. Path and query/body/form decoding issues retain their specific
pointers.

`headers`, `cookies`, and `signal` are materialized lazily. A handler that does
not read them does not pay for building them. Middleware always receives raw
headers and cookies; when a route has a `headers` or `cookies` schema, the
handler's corresponding context property is the validated output.

Raw routes still receive the original body `Buffer` for form content types;
only typed route handlers get the parsed form map. Multipart text fields become
the typed body value and file parts are exposed through `ctx.files`.

### Route groups, middleware, guards, and locals

Application middleware runs in registration order around matched and unmatched
requests. Group middleware applies to routes registered after the group's `use`
call and wraps route-level middleware; guards run after input validation and
before the handler. All middleware, guards, and handlers share `ctx.locals`.

```ts
import {
  createServer,
  HttpError,
  json,
  withHeaders,
} from "keldstone-node";

const server = createServer({
  requestId: { header: "x-request-id", trustIncoming: true },
});

server.use(async (ctx, next) => {
  ctx.locals.set("started", true);
  return withHeaders(await next(), { "x-frame-options": "DENY" });
});

server.group("/api", (api) => {
  api.use(async (_ctx, next) => next());
  api.get("/users/{id}", {
    guards: [
      (ctx) => {
        if (ctx.params.id === "blocked") {
          throw new HttpError(403, "Forbidden");
        }
      },
    ],
    handler: (ctx) =>
      json({
        id: ctx.params.id,
        requestId: ctx.requestId,
        started: ctx.locals.get("started"),
      }),
  });
});
```

Middleware is raw request middleware: its context exposes `method`, `path`,
`rawUrl`, `hasBody`, `bodyStreaming`, `headers`, `cookies`, `locals`,
`requestId`, `signal`, `session`, `cookieJar`, and the request extensions. Call
`await next()` for the downstream response or return a response directly to
short-circuit. `await ctx.readBody()` buffers the request body once and
downstream parsing reuses that buffer; `hasBody` and `bodyStreaming` describe
whether the incoming request has a body and whether the matched route consumes
it as a raw stream. `withHeaders` returns a copy of a response with additional
headers. A thrown `HttpError` becomes a Problem Details response.

`requestId` accepts `true` for generated ids on `x-request-id`, or options:

```ts
createServer({
  requestId: {
    header: "x-request-id",
    trustIncoming: true,
    generate: () => crypto.randomUUID(),
  },
});
```

Client-supplied values are ignored unless `trustIncoming` is true. The id is
available as `ctx.requestId` and is added to every response.

### Raw routes, fallback, and method-not-allowed handlers

`server.raw(method, path, handler)` and `group.raw(method, path, handler)`
register raw routes. Raw handlers receive the buffered body as a `Buffer`
without JSON parsing or Standard Schema validation, together with the decoded
`params`, parsed `query`, `rawQuery`, lower-case `headers`, `trailers`,
`version`, exact `target`, optional `peerPort`/`protocol`, `locals`, `requestId`,
and `signal`. Application and group middleware still wrap raw routes.

```ts
import { createServer, json } from "keldstone-node";

const server = createServer();
server.raw("POST", "/raw/{id}", (ctx) =>
  json({
    id: ctx.params.id,
    query: ctx.query,
    bytes: ctx.body?.length ?? 0,
  }),
);
server.fallback((ctx) => json({ missing: ctx.path }, { status: 404 }));
server.methodNotAllowed((ctx) =>
  json({ allowed: ctx.allowed }, { status: 405 }),
);
```

Fallback handlers run for unmatched paths; method-not-allowed handlers run for
unsupported methods on matched paths. Their raw contexts include the request
body (where present), and method-not-allowed contexts include `allowed`. The
computed `Allow` header is preserved on 405 responses unless the handler sets
its own. Fallback and method-not-allowed handlers are app-wide.

#### Streaming request bodies

Set `streamRequestBodies: true` on the server and on a raw route to expose
`ctx.bodyStream` instead of buffering `ctx.body`:

```ts
import { createServer, HttpError, json } from "keldstone-node";

const server = createServer({ streamRequestBodies: true });
server.raw(
  "POST",
  "/stream",
  async (ctx) => {
    const stream = ctx.bodyStream;
    if (stream === undefined) {
      throw new HttpError(400, "Bad Request", "a body is required");
    }
    let total = 0;
    for await (const chunk of stream) {
      total += chunk.length;
    }
    return json({ total });
  },
  { streamRequestBodies: true },
);
```

`ctx.body` is `undefined` for a streaming route and `ctx.bodyStream` is a
`RequestBody` with `nextChunk()`, `readToEnd()`, `bytesRead`, and async
iteration. The byte limit is applied as chunks are read; an uncaught
`RequestBodyTooLargeError` becomes a 413 Problem Details response. Route opt-in
without both server and route flags keeps buffered behavior. Typed routes and
multipart forms remain buffered.

### Custom status handlers

`server.status(status, handler)` replaces the final response for a status code
after routing, handlers, fallback handlers, timeouts, and error recovery. The
handler runs once; a returned status is not handled recursively. Returning the
provided `ctx.response` or `undefined` preserves the original response, and
throwing produces a sanitized 500 Problem Details response.

```ts
import { createServer, json, withHeaders } from "keldstone-node";

const server = createServer();
server.status(404, (ctx) =>
  json({ missing: ctx.path, requestId: ctx.requestId }, { status: 404 }),
);
server.status(500, (ctx) =>
  withHeaders(ctx.response, { "x-error-handler": "yes" }),
);
```

`StatusContext` exposes `status`, the original `response`, `method`, `path`,
raw `query`, `headers`, `locals`, and `requestId`. Status handlers are
app-wide. In this adapter they run after user middleware has produced the
response; use request/response middleware for middleware-scoped behavior.

### Standard Schema validation

Any Standard Schema v1 validator (for example Zod) can be supplied for
`params`, `query`, `body`, `headers`, and `cookies`:

```ts
import { z } from "zod";
import { createServer, json } from "keldstone-node";

const server = createServer();
server.get("/users/{id}", {
  params: z.object({ id: z.coerce.number().int() }),
  query: z.object({ verbose: z.coerce.boolean().optional() }),
  handler: (ctx) => json({
    id: ctx.params.id,
    verbose: ctx.query.verbose,
  }),
});
```

`ctx.params`, `ctx.query`, `ctx.body`, `ctx.headers`, and `ctx.cookies` infer
the validator output types. With only the function shorthand they are raw
types: `Record<string, string>`, `Record<string, string | string[]>`, `unknown`,
raw headers, and raw cookies.

When header/cookie schemas are supplied, issues use pointers such as
`#/headers/x-api-key` or `#/cookies/session`. Middleware still sees the raw
header and cookie values.

Validation runs in TypeScript; the Node adapter never interprets Standard
Schema. All configured validators run and their issues are combined. Issues use
the same Problem Details shape as Rust:

```json
{
  "type": "about:blank",
  "title": "Bad Request",
  "status": 400,
  "errors": [
    {
      "pointer": "#/query/limit",
      "code": "invalid",
      "message": "Too small"
    }
  ]
}
```

### Content negotiation

Routes can constrain their accepted request media types and acceptable response
media types with `consumes` and `produces`:

```ts
const server = createServer();
server.post("/users", {
  consumes: "application/json",
  produces: ["application/json", "text/plain"],
  body: z.object({ name: z.string() }),
  handler: (ctx) => {
    const best = ctx.accepted.bestOf(["application/json", "text/plain"]);
    return best === "text/plain" ? text("plain") : json({ name: ctx.body.name });
  },
});
```

A route whose `consumes` list does not match the request `Content-Type` returns
`415 Unsupported Media Type`; a `produces` list with no acceptable `Accept`
match returns `406 Not Acceptable`. Routes with `produces` set `Vary: Accept` on
their responses. The `Accepted` value on handler, raw, and middleware contexts
is created lazily and exposes `accept`, `contentType`, `bestOf(available)`, and
`accepts(mediaType)`. Raw routes accept the same options. Invalid configured
media types fail route registration.

Shared Rust/Node HTTP cases cover route, error, query and path validation, and
body handling against both real contract servers, in addition to the shared
contract manifest fixture.

The adapter maps validator issue paths into `#/path`, `#/query`, `#/body`,
`#/headers`, or `#/cookies`; validator-specific issue codes are not preserved,
so every issue uses the stable code `invalid`. Validator output replaces the
raw context values. Schema validation may be synchronous or asynchronous. Body
validators receive the parsed JSON value, the parsed URL-encoded form object,
the multipart text-field object, or the raw Buffer for other content types.

### Multipart uploads

Multipart text fields are validated by the `body` schema and available as
`ctx.body`. File parts are available through `ctx.files`, keyed by field name;
repeated file fields become arrays.

```ts
import { createServer, HttpError, json, UploadedFile } from "keldstone-node";
import { z } from "zod";

const server = createServer({
  multipartLimits: {
    memoryThresholdBytes: 256 * 1024,
    maxPartBytes: 16 * 1024 * 1024,
    maxParts: 64,
  },
});

server.post("/upload", {
  body: z.object({ note: z.string() }),
  handler: async (ctx) => {
    const entry = ctx.files.avatar;
    if (!(entry instanceof UploadedFile)) {
      throw new HttpError(400, "Bad Request", "avatar is required");
    }
    const bytes = await entry.readAll();
    return json({
      note: ctx.body.note,
      name: entry.fileName,
      type: entry.contentType,
      size: entry.size,
      spilled: entry.spilled,
      bytes: bytes.length,
    });
  },
});
```

`UploadedFile` exposes `fieldName`, `fileName`, `contentType`, `size`,
`spilled`, `path`, `readAll()`, and `createReadStream()`. Files at or below the
memory threshold stay in memory; larger files are spooled to a request-scoped
temporary directory. `path` is valid while the handler is running and the
directory is removed after the response is finalized. Multipart limits default
to the server body limit for total/part bytes, 1 MiB for fields, 64 parts, and
256 KiB for the memory threshold. For uncompressed requests that middleware has not already read, multipart
bodies are consumed incrementally through Busboy and file parts spill to disk
as soon as they cross the memory threshold. Requests that use request
decompression or were already buffered by middleware still fall back to
buffered multipart parsing.

## Responses and errors

A handler may return:

- `undefined`: `204 No Content`;
- a string: UTF-8 `text/plain`;
- a `Buffer` or `Uint8Array`: `application/octet-stream`;
- any other JSON-serializable value: `application/json`;
- structured format helpers: `xml(value, { root })` for `application/xml`
  (root defaults to `root`), `yaml(value)` for `application/yaml`, and
  `msgpack(value)`/`messagePack(value)` for `application/msgpack`;
- a helper result from `json`, `xml`, `yaml`, `msgpack`/`messagePack`, `text`,
  `raw`, `stream`, `empty`, `redirect`, or `problem`; response modifiers such as
  `withHeaders` and `withTrailers` attach headers or trailing fields.

The helpers accept a status and headers where applicable:

```ts
import { empty, json, problem, raw, redirect, stream, text } from "keldstone-node";

json({ ok: true }, { status: 201, headers: { "x-custom": "yes" } });
text("hello");
raw(Buffer.from("bytes"));
stream(chunks, { headers: { "content-type": "text/plain" } });
empty();
redirect("/new-location", 301);
problem(409, "Conflict", "already exists");
```

`stream(body, options?)` accepts an async iterable of strings or byte chunks and
writes each chunk with backpressure. Pass `contentLength` when the byte count is
known to advertise `Content-Length`; otherwise the length is omitted. Streaming
responses work over HTTP/1.1, TLS, and HTTP/2. `HEAD`, 204, 205, and 304
responses do not send the stream body. `withHeaders` and custom status handlers
preserve streaming responses.

### Server-Sent Events

`sse()` wraps an async iterable of events in a streaming `text/event-stream`
response. Events accept `SseEvent` instances, plain event objects, or strings.

```ts
import { createServer, sse, SseEvent } from "keldstone-node";

const server = createServer();
server.get("/events", () =>
  sse(
    (async function* () {
      yield new SseEvent("hello", { event: "message", id: "1" });
    })(),
    { keepAliveMs: 15_000 },
  ),
);
```

SSE responses set `Content-Type: text/event-stream`, `Cache-Control: no-cache`,
and `X-Accel-Buffering: no`. Event fields are framed as `event`, `id`, `retry`,
and multi-line `data` fields; `event` and `id` values are folded to one line.
With `keepAliveMs`, an idle stream receives `:\n\n` comment keep-alives.

`SseEventLog` provides a bounded `Last-Event-ID` replay window with `push()` and
`since(cursor)`; an evicted cursor throws `SseReplayError`. `lastEventId(headers)`
extracts the request cursor.

Response statuses must be integers from 200 to 599. Header names and values
are validated before they reach the Node transport. Transport-owned headers
(`Content-Length`, `Transfer-Encoding`, `Connection`, `Keep-Alive`, `Date`,
`Trailer`, and `Upgrade`) are supplied by Node rather than the handler. A
handler can throw `HttpError(status, title, detail?)` to produce a Problem
Details response. Other thrown values produce a sanitized 500 Problem Details
response and are passed to `onError` when configured. Middleware rejections,
raw streaming failures, and WebSocket handler failures are isolated per
request: failing streams close their response/connection, failing WebSocket
handlers close with 1011, and subsequent requests continue to be served.

The adapter produces the shared Problem Details shape for:

- `404 Not Found` for an unmatched path;
- `405 Method Not Allowed` and `Allow` for a known path with another method;
- `413 Payload Too Large` when the buffered body exceeds 16 MiB;
- `503 Service Unavailable` when the in-flight bound is saturated;
- `504 Gateway Timeout` when the request deadline expires.

## Trailers

Raw routes expose any request trailers received after the body as
`ctx.trailers`, including when accessed after consuming a streamed request.
Attach response trailers with `withTrailers(response, headers)`; reserved
transport fields (`content-length`, `transfer-encoding`, `connection`, and
similar) are rejected. A response with trailers omits `Content-Length` so
HTTP/1.1 sends a chunked body and trailing fields, and it works for both
buffered and streamed response bodies:

```ts
import { json, withTrailers } from "keldstone-node";

server.raw("POST", "/upload", (ctx) =>
  withTrailers(json({ size: ctx.body?.length ?? 0 }), {
    "x-checksum": "abc123",
  }),
);
```

Native transports exchange the same trailer fields through the N-API bridge.
Node-native covers buffered and streamed HTTP/1.1 request trailers, HTTP/2
request trailers, and buffered/streamed response trailers across HTTP/1.1 and
HTTP/2; native preview HTTP/3 and streamed request trailer coverage remains
under the ADR 0036 transport exception.

## CORS and security headers

CORS is configured app-wide:

```ts
const server = createServer({
  cors: {
    origins: ["https://app.example"],
    methods: ["GET", "POST"],
    allowedHeaders: ["content-type", "x-api-key"],
    exposedHeaders: ["x-request-id"],
    allowCredentials: true,
    maxAgeSeconds: 600,
  },
});
```

Preflights (`OPTIONS` with `Origin` and `Access-Control-Request-Method`) are
answered with 204 before routing and are wrapped by application middleware.
Allowed preflights receive the configured grant headers; disallowed preflights
still receive 204 without grant headers so the browser does not proceed.
Preflights always include
`Vary: Origin, Access-Control-Request-Method, Access-Control-Request-Headers`.
Actual requests with a disallowed origin are served normally without CORS
headers. Exact origin lists reflect the request origin and add `Vary: Origin`;
`origins: "*"` emits `*` when credentials are disabled. Credentialed CORS
requires an exact origin allowlist: an any-origin policy grants no origins
while `allowCredentials` is true, and `Origin: null` is rejected in credentialed
mode even when it appears in the allowlist. Exact allowlisted origins continue
to receive the reflected `Access-Control-Allow-Origin` and
`Access-Control-Allow-Credentials: true`. The default allowed methods are the
standard HTTP methods, and the default `allowedHeaders` policy reflects any
requested headers.

`securityHeaders: true` adds the secure defaults:

- `Content-Security-Policy: default-src 'none'; frame-ancestors 'none'; base-uri 'self'`
- `Strict-Transport-Security: max-age=31536000; includeSubDomains` on HTTPS
- `X-Content-Type-Options: nosniff`
- `X-Frame-Options: DENY`
- `Referrer-Policy: no-referrer`
- `Permissions-Policy: camera=(), microphone=(), geolocation=()`
- `Cross-Origin-Opener-Policy: same-origin`

Pass an object to replace individual values, disable CSP or HSTS with `false`,
or add/replace headers with `headers`. HSTS uses the effective request scheme,
including a trusted proxy's `Forwarded: proto=https` or `X-Forwarded-Proto`.
Security headers apply to every final response, including errors and CORS
preflights.

## Trusted proxies

Trusted-proxy processing is opt-in:

```ts
const server = createServer({
  trustedProxies: {
    loopback: true,
    cidrs: ["10.0.0.0/8", "2001:db8::/32"],
    addresses: ["192.0.2.10"],
  },
});
```

Only requests whose direct peer matches the configured addresses, CIDRs, or
loopback addresses trust forwarding headers. `trustedProxies: true` trusts
loopback peers. The standard RFC 7239 `Forwarded` header takes precedence over
`X-Forwarded-For` and `X-Forwarded-Proto`. When a `Forwarded` header is present
but invalid, both standard and legacy forwarding metadata are ignored for that
request. Valid chains select the rightmost untrusted address, falling back to
the leftmost address when every hop is trusted. Only IP identifiers are
accepted for the client address; ports and bracketed IPv6 forms are parsed.

Handlers, raw handlers, and middleware expose `ctx.clientIp` (effective client,
falling back to the direct peer), `ctx.peerIp` (direct peer), and `ctx.scheme`
(`"http"` or `"https"`). IPv4-mapped IPv6 peer addresses are normalized.
Malformed forwarding values are ignored.

## Cookies

The `cookies` server option enables a request-scoped `ctx.cookieJar`:

```ts
import { randomBytes } from "node:crypto";
import { createServer, text } from "keldstone-node";

const key = randomBytes(64);
const previousKey = randomBytes(64);
const server = createServer({
  cookies: {
    signingKey: key,
    privateKey: key,
    previousPrivateKeys: [previousKey],
  },
});

server.get("/login", (ctx) => {
  const jar = ctx.cookieJar;
  if (jar === undefined) {
    return text("cookie jar unavailable", { status: 500 });
  }
  jar.addSigned("user", "ada", {
    path: "/",
    httpOnly: true,
    secure: true,
    sameSite: "lax",
    maxAge: 3600,
  });
  jar.addPrivate("token", "secret", { path: "/", httpOnly: true });
  return text("ok");
});
```

`CookieJar` exposes `get`, `getSigned`, `getPrivate`, `add`, `addSigned`,
`addPrivate`, and `remove`. `get` returns a raw cookie value; `getSigned`
verifies the signature; `getPrivate` decrypts and reissues a cookie verified
with a previous private key using the current key. Missing signing/private keys
throw `CookieJarError` from the corresponding add method and make verification
return `undefined`. Cookie writes are emitted as `Set-Cookie` headers when the
final response is written, preserving any `Set-Cookie` headers the handler
returned. `remove` sends an empty value with `Max-Age=0` and a 1970 expiry using
the supplied path/domain attributes.

Cookie keys accept strings (UTF-8) or byte arrays. A 32-byte value is used
directly. Values of at least 64 bytes are treated as Rust cookie-crate keys:
the first 32 bytes sign and bytes 32–63 encrypt, so the same master key can be
passed as both `signingKey` and `privateKey`. Signed values use
`base64(HMAC-SHA256(value)) + value`; private values use
`base64(nonce || AES-256-GCM(ciphertext, tag))` with the cookie name as
additional authenticated data, matching the Rust cookie crate wire formats.
Cookie attributes follow the maintained `cookie` package (`maxAge` in seconds,
`expires`, `path`, `domain`, `httpOnly`, `secure`, `sameSite`, `partitioned`,
`priority`).

Raw `ctx.cookies` remains available without enabling the jar.

## Sessions

The `sessions` server option enables lazy server-side sessions:

```ts
import { randomBytes } from "node:crypto";
import {
  MemorySessionStore,
  createServer,
  json,
} from "keldstone-node";

const sessions = new MemorySessionStore({ maxEntries: 4096 });
const server = createServer({
  sessions: {
    key: randomBytes(64),
    previousKeys: [randomBytes(64)],
    cookieName: "sid",
    ttlMs: 24 * 60 * 60 * 1000,
    sliding: false,
    secure: true,
    httpOnly: true,
    sameSite: "lax",
    path: "/",
    store: sessions,
  },
});

server.get("/session", (ctx) => {
  const session = ctx.session;
  if (session === undefined) {
    return json({ id: null });
  }
  const visits = (session.get("visits") ?? 0) + 1;
  session.set("visits", visits);
  return json({ id: session.id, visits });
});
```

`Session` exposes `id`, `get(key)`, `set(key, value)`, `remove(key)`, `clear()`,
`destroy()`, and `isDestroyed()`. Values are JSON-serialized on write and
returned as fresh copies on read. Sessions are lazy: no cookie or store record
is written until the first mutation. `destroy()` deletes the store record and
sends a clearing `Set-Cookie` (`Max-Age=0`). Existing sessions are reissued when
`sliding` is enabled or when the incoming cookie was verified with a previous
signing key; sliding also extends the stored expiry. Signing keys accept the
same 32-byte/64-byte material rules as cookie keys, and session cookies use the
Rust cookie-crate signed format.

The default store is a bounded in-memory store (4096 entries) that evicts
expired entries and the least recently seen session at capacity. Supply a
custom `SessionStore` with `load`, `save`, and `delete` for shared storage.
`SqlSessionStore` implements the fixed `keldstone_sessions` table used by the Rust
SQLx store, with PostgreSQL (`$1`) and MySQL/SQLite (`?`) placeholders. Wrap an
application SQL driver as a client exposing `query(sql, params)` returning
`{ rows }`; supply `transaction(callback)` to keep saves atomic.

```ts
import { CREATE_SESSIONS_TABLE_SQL, SqlSessionStore } from "keldstone-node";

const store = new SqlSessionStore({ client: sqlClient, dialect: "postgres" });
// Applications own migrations and run CREATE_SESSIONS_TABLE_SQL first.
await store.purgeExpired();
```

Redis-backed stores mirror the `keldstone-redis` crate's default `keldstone:`
namespace and Lua scripts. Wrap a Redis client with `get(key)`,
`set(key, value, { px? })`, `del(key)`, and `eval(script, keys, args)`:

```ts
import {
  RedisIdempotencyStore,
  RedisRateLimitStore,
  RedisResponseCacheStore,
  RedisSessionStore,
} from "keldstone-node";

const sessions = new RedisSessionStore({ client: redis, prefix: "app" });
const limits = new RedisRateLimitStore({ client: redis });
const idempotencyStore = new RedisIdempotencyStore({ client: redis });
const cacheStore = new RedisResponseCacheStore({ client: redis });
```

Sessions and response-cache entries store JSON with millisecond expiry;
idempotency and response-cache wire payloads use the Rust base64 header/body
format so both runtimes can share keys. Redis Cluster and Sentinel discovery are
left to the application's client.

Store failures produce a sanitized 500 response. Session cookies default to
`Secure`, `HttpOnly`, `SameSite=Lax`, `Path=/`, and a 24-hour lifetime.
Session loading runs before routing and middleware, so `ctx.session` is
available throughout the request pipeline. Sessions do not implicitly enable the
cookie jar.

## CSRF and flash

CSRF protection is session-backed and opt-in:

```ts
const server = createServer({
  sessions: { key: randomBytes(64) },
  csrf: { headerName: "x-csrf-token" },
});
```

Safe methods (`GET`, `HEAD`, `OPTIONS`, `TRACE`) create or reuse a UUID token in
the session under `__keldstone_csrf` and expose it as `ctx.csrfToken`. Unsafe
methods require that token in the configured header; a missing session, token,
or matching value returns a 403 Problem Details response with `Cache-Control:
no-store`. The comparison is constant-time. A request without a session, or
with `csrf` enabled without `sessions`, receives a 500 response. CSRF runs
before routing and application middleware.

Flash messages are also session-backed and opt-in:

```ts
const server = createServer({
  sessions: { key: randomBytes(64) },
  flash: { maxMessages: 8, maxMessageBytes: 4096 },
});
```

Incoming messages are removed from the session under `__keldstone_flash` before
routing and exposed through `ctx.flash`. `FlashMessages` provides `messages()`,
`incoming()`, `length`, `isEmpty`, and `push(message)`. Limits default to 8
messages per direction and 4096 UTF-8 bytes per message. Incoming entries over
the byte limit are dropped and the list is truncated to the count limit. Pushes
over either limit throw `FlashError` with code `message_too_large` or
`too_many_messages`; outgoing messages are written back after the inner
pipeline, unless the session was destroyed. Flash without sessions returns a
500 Problem Details response explaining the requirement. When both features are
enabled, CSRF validation runs before incoming flash messages are consumed.

## Static files

Mount a static-file service with `serveStatic`:

```ts
const server = createServer();
server.serveStatic("/assets", {
  root: "public",
  index: ["index.html"],
  precompressed: true,
  directoryListing: false,
  spaFallback: false,
  cacheControl: "public, max-age=0, must-revalidate",
});
```

`serveStatic` registers an exact-prefix route and a `{*path}` catch-all route.
Specific API routes retain router priority over a root static mount. The root is
canonicalized at registration. Supported behavior includes GET/HEAD serving,
strong ETags, Last-Modified, `If-None-Match`, `If-Modified-Since`,
single/multiple byte ranges with 206/416, `If-Range`, index files, SPA fallback,
`.br`/`.gz` precompressed siblings selected by `Accept-Encoding`, MIME types,
`Accept-Ranges`, `nosniff`, and configurable cache headers. More than 16 ranges
or malformed ranges are served as the full representation; unsatisfiable ranges
are coalesced. Multiple satisfiable ranges produce `multipart/byteranges`.
`pathParameter` defaults to `path`, and `index` defaults to `["index.html"]`.

Traversal, parent components, backslashes, NUL bytes, root escapes, and symlinks
resolving outside the root are rejected. With `directoryListing: true`, missing
index files render an escaped HTML listing, directories redirect to a trailing
slash with 308, and entries resolving outside the root are omitted. Use
`group.serveStatic(...)` to mount under a group prefix with that group's
middleware.

## Compression and decompression

Response compression is opt-in:

```ts
const server = createServer({
  compression: {
    minSize: 1024,
    encodings: ["br", "gzip"],
    brotliQuality: 4,
    gzipLevel: 6,
    streaming: true,
  },
});
```

The default policy is gzip-only with a 1 KiB minimum. Eligible complete buffered
responses have a compressible media type (`text/*`, `application/json`,
`application/problem+json`, `application/javascript`, `application/xml`,
`image/svg+xml`, or `application/*+json`/`+xml`), no existing `Content-Encoding`,
and at least `minSize` bytes. The adapter chooses the first configured codec the
request's `Accept-Encoding` accepts, uses compressed bytes only when they are
smaller, and adds `Vary: Accept-Encoding` to eligible responses even when the
identity representation is sent. With `streaming: true`, eligible streaming
responses are compressed through a zlib transform, omit any original
`Content-Length`, and keep `Vary: Accept-Encoding`; SSE (`text/event-stream`) is
never compressed. Streaming compression does not apply `minSize` because the
complete length is unknown. Streaming responses remain unchanged by default.
`gzip`, `deflate`, `br`, and `zstd` are supported when the Node runtime provides
them.

Request decompression is independently opt-in:

```ts
const server = createServer({
  requestDecompression: {
    encodings: ["gzip", "deflate", "br"],
    maxBodyBytes: 1024 * 1024,
  },
});
```

The raw request body still obeys `bodyLimitBytes`; decoded bytes are bounded by
`maxBodyBytes` (1 MiB by default). Supported request codings are `gzip`,
zlib-wrapped `deflate`, `br`, and `zstd` when available. Stacked or unsupported
codings return 415, malformed bodies return 400, and decoded bodies over the
limit return 413. Successful decoding removes `Content-Encoding` and
`Content-Length` from semantic handler/raw headers before body parsing. For
routes with application, group, or route middleware decode before middleware
runs: middleware sees the filtered headers and `ctx.readBody()` returns decoded
bytes. Buffered and fallback bodies are read before middleware; raw streaming
routes expose a lazy decoded stream to middleware and to `ctx.bodyStream`, so
handlers still consume decoded bytes incrementally. Without middleware, typed
and buffered raw routes decode after their body read; raw streaming routes and
streamed multipart forms decode through a zlib transform while consumed,
including the decoded-size bound.

## Authentication and authorization

Handler, raw, and middleware contexts expose `ctx.auth` for extracting
credentials:

```ts
server.get("/me", (ctx) => {
  const token = ctx.auth.bearer().token;
  const credentials = ctx.auth.optionalBasic();
  const key = ctx.auth.apiKey({ query: "api_key" });
  return json({
    token,
    username: credentials?.username ?? null,
    key: key.value,
  });
});
```

`bearer()` and `basic()` read the `Authorization` header (or a custom header
name); `optionalBearer()` and `optionalBasic()` return `undefined` when the
header is absent. `apiKey()` accepts a header name, or exactly one of
`{ header }`, `{ query }`, and `{ cookie }`; `optionalApiKey()` has the same
shape with optional absence. Bearer parsing requires the `Bearer` scheme and
one token; Basic uses strict base64, UTF-8 decoding, and the first `:` as the
separator. Missing, duplicate, and malformed inputs throw `AuthInputError` and
become 400 Problem Details validation errors with pointers such as
`#/headers/authorization` or `#/query/api_key`. `BearerToken`, `BasicCredentials`,
and `ApiKey` redact secrets in string/JSON representations.

Verified principals are represented by `Principal`, with `subject`, optional
`issuer`, `roles`, `scopes`, and `claims`. Middleware, guards, and handlers can
set or replace `ctx.principal`; the value is shared across the request pipeline.
Authorization guard helpers are available for route definitions:

```ts
server.get("/admin", {
  guards: [
    requireAuthenticated({ challenge: "Bearer" }),
    requireRole("admin", { challenge: "Bearer" }),
    requireScope("write"),
  ],
  handler: (ctx) => json({ subject: ctx.principal?.subject }),
});
```

`requireRole` and `requireScope` accept a string or an array and allow any
listed value. Missing principals produce 401 `Unauthorized`; failed role/scope
checks produce 403 `Forbidden`. Guards run after input validation and before
the handler. `AuthorizationError` supports optional `detail` and a 401
`WWW-Authenticate` challenge, and these controlled denials are not reported to
`onError`.

JWT/JWKS/OIDC verification uses Node's crypto primitives and mirrors the
`keldstone-auth-jwt` model:

```ts
import {
  JwtVerifier,
  jwtAuthentication,
  oidcJwtVerifier,
} from "keldstone-node";

const verifier = new JwtVerifier({
  jwks: { url: "https://idp.example/.well-known/jwks.json" },
  issuers: ["https://idp.example"],
  audiences: ["my-client"],
});

const oidc = await oidcJwtVerifier({
  issuer: "https://idp.example",
  clientId: "my-client",
});

server.use(jwtAuthentication(verifier));
// Or, for optional authentication:
server.use(jwtAuthentication(verifier, { optional: true }));
```

The verifier supports HS256/384/512 (shared secret only), RS256/384/512,
PS256/384/512, ES256/384/512, and EdDSA. JWKS defaults mirror the Rust adapter:
RS256, ES256, and EdDSA; HMAC algorithms require an explicit secret. Remote
JWKS requires HTTPS unless `allowInsecureJwksHttp` is set for local tests.
Embedded `jwk`/`jku` headers are rejected, `exp` is required, optional `nbf` is
checked, and issuer/audience claims require configured matches with a 30-second
default leeway. Tokens are bounded (16 KiB default), JWKS documents are bounded
(512 KiB), responses are cached with `Cache-Control` max-age handling, and
unknown keys trigger a cooldown-limited refresh. Roles and scope claims accept
arrays or comma/whitespace-separated strings; `oidcJwtVerifier` performs
discovery, filters advertised asymmetric algorithms, and accepts per-call nonce
verification. The bearer middleware installs a `Principal` and returns 401
Problem Details with `WWW-Authenticate` for missing/invalid credentials, or 503
when the JWKS is unavailable.

Password hashing uses an Argon2id PHC adapter with OWASP baseline defaults
(19 MiB, 2 iterations, 1 lane), random 16-byte salts, and the same 1024-byte
password bound as `keldstone-auth-password`:

```ts
import { PasswordHasher } from "keldstone-node";

const passwords = new PasswordHasher();
const encoded = await passwords.hash("correct horse");
const valid = await passwords.verify("correct horse", encoded);
const rehash = passwords.needsRehash(encoded);
```

Async and synchronous `hash`/`verify` methods are available. Malformed hashes
and wrong passwords verify as false; invalid parameters and oversized
passwords throw `PasswordError`. Node 24.7+ uses built-in `crypto.argon2`; on
older Node runtimes install the optional `argon2` package as a fallback.

Application-owned Apache Casbin enforcers adapt through `CasbinAuthorizer`:

```ts
import { casbinGuard } from "keldstone-node";

server.get("/users/{id}", {
  guards: [casbinGuard(enforcer)],
  handler: (ctx) => json({ id: ctx.params.id }),
});
```

The adapter calls `enforcer.enforce(subject, routeTemplate ?? path, method)`
and fails closed: a missing principal becomes 401, and false or a thrown
enforcer error becomes 403. Policy loading, adapters, and updates remain
application-owned.

## Health and metrics

Liveness and readiness endpoints use explicit JSON status bodies:

```ts
import { Health, createServer } from "keldstone-node";

const health = new Health()
  .check("database", () => true)
  .check("cache", async () => true);

const server = createServer();
server.serveLiveness("/live");
server.serveReadiness("/ready", health);
```

Liveness returns 200 `{"status":"ok"}`. Readiness runs checks in registration
order and returns 200 `{"status":"ok","checks":{...}}` or 503
`{"status":"unavailable","checks":{...}}`. Checks may be synchronous or
asynchronous; thrown errors and rejected promises count as failed checks. Both
endpoints use `application/json` and `Cache-Control: no-store`. `Health.isReady()`
reports the aggregate check state directly.

Metrics are recorded when a server has a `Metrics` registry:

```ts
import { Metrics, createServer } from "keldstone-node";

const metrics = new Metrics();
const server = createServer({ metrics });
server.get("/users/{id}", (ctx) => json({ id: ctx.params.id }));
server.get("/metrics", metrics.handler());
```

Recorded labels use the matched route template or `<not-found>`,
`<method-not-allowed>`, `<auto-options>`, `<options-star>`, or
`<invalid-target>`. `Metrics.renderPrometheus()` exports
`keldstone_http_requests_total` and the
`keldstone_http_request_duration_seconds` histogram with the standard low-latency
buckets. `Metrics.response()` returns the Prometheus text response
(`text/plain; version=0.0.4; charset=utf-8`); `Metrics.handler()` returns a
route handler for it. Metrics are recorded after status handlers and other final
response shaping; the metrics route's current request is recorded after its body
is rendered.

## Tracing and request logging

`tracing` receives one event per completed HTTP response with the final method,
path (without the query string), status, elapsed milliseconds, and request id
when one was resolved:

```ts
const server = createServer({
  requestId: { header: "x-request-id" },
  tracing: (event) => {
    console.info(formatRequestTrace(event));
  },
});
```

The callback runs after status handlers, metrics, rate-limit headers, and other
final response shaping. It may be synchronous or asynchronous; an async callback
is fire-and-forget. Exceptions and rejected promises from the callback are
ignored so logging cannot break the response. `formatRequestTrace(event)` returns
a compact line such as `GET /users/42 200 1.23ms request_id=...`. WebSocket
upgrade requests bypass the HTTP finalizer and are not reported as trace
events.

### OpenTelemetry

OpenTelemetry support is an API bridge; no SDK or exporter is bundled. Pass a
meter to `Metrics` to record `http.server.request.count` and
`http.server.request.duration` with `http.request.method`, `http.route`, and
`http.response.status_code` attributes, or pass `true` to use the global meter
provider:

```ts
const metrics = new Metrics({ openTelemetry: true });
const server = createServer({
  metrics,
  tracing: openTelemetryTracing(),
});
```

`openTelemetryTracing()` returns a request tracer that emits one
`keldstone.request` server span with `method`, `path`, `status`, `latency_ms`,
and optional `request_id` attributes, matching the Rust tracing span fields.
Pass `{ tracer }` to use a specific tracer. Configure an OpenTelemetry provider
and exporter in the application when remote export is required.

## Response caching

Response caching is a middleware so it composes with app, group, or route
middleware in the usual order:

```ts
import { createServer, json, responseCache } from "keldstone-node";

const server = createServer();
server.use(
  responseCache({
    ttlMs: 60_000,
    maxEntries: 1024,
    maxBodyBytes: 1024 * 1024,
    varyHeaders: ["accept-language"],
  }),
);
server.get("/reports", () => json({ total: 42 }));
```

Only `GET` and `HEAD` are considered. The cache key includes the host, the raw
request target (`ctx.rawUrl` on middleware contexts), and configured
`varyHeaders`. Requests with `Range`, `Cache-Control: no-store`, or
`Cache-Control: no-cache` bypass the cache. Cache hits return the stored
response with an `Age` header; `HEAD` shares a `GET` entry and still sends the
stored `Content-Length`.

Requests carrying a credential header (`Authorization`, `Cookie`,
`Proxy-Authorization`, `x-api-key`, or a configured `credentialHeaders` entry)
or a verified `ctx.principal` bypass the cache. Add application-specific
credential headers with `credentialHeaders`:

```ts
server.use(
  responseCache({
    ttlMs: 60_000,
    credentialHeaders: ["x-tenant-token"],
  }),
);
```

With `cacheAuthenticated: true`, those requests are cached instead. The cache
key then includes the values and presence flags of every default and configured
credential header, plus the serialized verified principal, so different API
keys, cookies, proxy credentials, tenants, and principals never share an entry.
Requests without credentials or a principal keep sharing the anonymous cache.
Register authentication middleware before `responseCache` so `ctx.principal` is
present when the cache key is computed; principals set later in the pipeline
(including by route guards) are not part of the key.

Cache keys use the `keldstone-response-cache-v2:` prefix, matching the Rust
response cache's v2 key scheme. Entries written under the earlier v1 prefix are
no longer read and expire under their original TTL.

A full 200 response without an ETag receives a weak ETag derived from its body.
Matching `If-None-Match` requests return 304 with the stored headers and no
body. Responses are stored only when they are complete buffered bodies within
`maxBodyBytes`, are status 200, have an ETag, have no `Set-Cookie` or
`Content-Range`, do not carry `Cache-Control: no-store`, `no-cache`, or
`private`, and use only configured `Vary` headers. Negotiation routes add
`Vary: Accept` before user middleware, so configure `varyHeaders: ["accept"]`
to cache them. Entries expire after `ttlMs`; the memory store keeps at most
`maxEntries` entries (1024 by default) and evicts the soonest-expiring entry.
Custom `ResponseCacheStore` implementations receive `get(key)` and `put(key,
cached)`; store failures fail open without breaking the response.

Caching happens inside the middleware pipeline before status handlers, CORS,
security headers, compression, request IDs, metrics, and tracing. Cached bodies
are therefore stored uncompressed and still pass through final response shaping
on every hit. `ResponseCache` exposes `.middleware()`; `responseCache(options)`
is the shorthand factory.

## Idempotency

Idempotency is a middleware for request deduplication:

```ts
import { idempotency } from "keldstone-node";

server.use(
  idempotency({
    ttlMs: 24 * 60 * 60 * 1000,
    inProgressTtlMs: 30_000,
    required: true,
    namespace: "orders",
  }),
);
```

By default, `POST` and `PATCH` requests require a single `Idempotency-Key`
header containing 1–255 visible ASCII characters. Missing keys return 400
`Idempotency-Key is required` when `required` is true; malformed or duplicate
keys return 400 `Idempotency-Key is malformed`. Routes that stream request
bodies reject idempotent requests carrying a body, and buffered bodies are read
once through `ctx.readBody()` before fingerprinting. The fingerprint hashes the
method, host, raw target, `Content-Type` headers, and buffered body. The store
scope defaults to the verified principal subject, or can be supplied with a
`scope(context)` hook. Store keys are a versioned SHA-256 (`v2:` followed by 64
hex digits) of the namespace, scope, and key using length-framed fields, so
colons or other delimiter characters in those values cannot alias another
namespace, scope, or key. The encoding matches the Rust idempotency store keys,
so shared stores can deduplicate across both runtimes. Records written by
earlier releases with colon-delimited keys are not read and expire under their
original TTL.

Without a verified `Principal`, callers that do not supply an explicit `scope`
share the empty scope namespace: credential headers such as `Authorization`,
`Cookie`, `Proxy-Authorization`, and `x-api-key` are not part of the default
scope or the request fingerprint. Register authentication middleware that sets
`ctx.principal` before the idempotency middleware, or supply
`scope(context)`, when requests with different credentials must not share
idempotency records.

A claimed key reports its state as follows:

- another request with the same fingerprint is pending → 409 `Conflict` with
  `Retry-After`;
- a completed response exists → replay it with `idempotent-replayed: true`;
- the key was reused with a different fingerprint → 422 `Unprocessable Entity`;
- the key was acquired → run the downstream pipeline.

Server-error responses release the claim so a retry can run again. Responses
that set `Set-Cookie`, would set a cookie through the cookie jar or session
finalization, stream their body, or exceed `maxResponseBytes` also release the
claim. Streamed or oversized responses become 500 Problem Details; 4xx
responses are stored for replay. Store failures return 503 `Service
Unavailable`. The shared default memory store retains at most 4096 entries and
honors completed TTLs and in-progress leases; `IdempotencyStore` exposes
`begin(key, fingerprint, ttlMs, inProgressTtlMs)`, `complete(...)`, and
`abort(...)`. `Idempotency` exposes `.middleware()`, and `idempotency(options)`
is the shorthand factory.

As with response caching, the middleware captures the downstream response
before status handlers, CORS, security headers, compression, request IDs,
metrics, and tracing; those still run for original and replayed responses.
Redis-backed stores remain part of the separate ecosystem tier.

## Contracts and manifests

Typed routes can declare explicit contract metadata for manifests, OpenAPI, and
generated clients:

```ts
server.get("/things/{id}", {
  params: z.object({ id: z.coerce.number() }),
  contract: {
    operationId: "getThing",
    name: "get_thing",
    summary: "Get one thing",
    description: "Returns a thing.",
    tags: ["things", "read"],
    input: {
      path: [
        {
          name: "id",
          schema: { kind: "integer", format: "uint32" },
          constraints: [{ kind: "minimum", value: 1 }],
        },
      ],
      query: [
        {
          name: "q",
          optional: true,
          schema: { kind: "string" },
          constraints: [{ kind: "min_length", value: 2 }],
        },
      ],
    },
    response: {
      status: 200,
      body: {
        kind: "object",
        fields: [
          { name: "id", schema: { kind: "integer", format: "uint32" } },
        ],
      },
    },
  },
  handler: (ctx) => json({ id: ctx.params.id }),
});
```

`contract` is explicit schema metadata because Standard Schema does not expose JSON
Schema by default. Body, field, and response schemas may be either the narrow
schema model below or raw JSON Schema documents. Raw documents are preserved in
OpenAPI and lowered into the narrow model for manifests; supported JSON Schema
types include objects, arrays, maps, string/integer/number/boolean/null scalars,
enums/consts, nullable unions, local `$ref`, and `oneOf`. Integer schemas still
require a JavaScript-safe format for generated contracts.
`standardJsonSchema(value, { direction?, target? })` extracts a raw document
from a Standard JSON Schema v1 validator (for example Zod) for use here.
Integer schemas may declare an 8/16/32-bit `format` or `int53`/`uint53`; raw
integer schemas with bounded `minimum`/`maximum` values infer `int32` or
`uint32`. Wider or unbounded integers must use `SafeU53`/`SafeI53`, a format
override, or strings, matching Rust client-contract limits.
The supported narrow schema kinds are `string`, `integer` (with `format`),
`number`, `boolean`, `file`, `null`, `enum`, `array`, `object`, `map`, `union`,
and `nullable`. Fields declare `name`, `optional`, `repeated`, `schema`, and
`constraints` (`minimum`, `maximum`, `min_length`, `max_length`, `pattern`,
`format`, and `in`). The body declares an optional name (default `body`), format
(`json`, `urlencoded`, `multipart`, `xml`, `yaml`, or `messagepack`), and schema;
multipart file fields are declared separately. Response metadata declares a 2xx
status, optional body schema, and media type (default `application/json`).
OpenAPI maps structured formats to `application/xml`, `application/yaml`, and
`application/msgpack`; generated manifests reject these formats because
generated clients do not support them, matching the Rust client pipeline. Path
field names must match
the route pattern parameters exactly, operation ids must be valid TypeScript
identifiers, and invalid contracts fail at route registration with
`ContractError`.

`server.contractManifest()` exports manifest version 1 with path/query/body
inputs and no constraints or route metadata. `contractManifestV2()` adds
headers, cookies, constraints, body format, operation metadata, and tags.
`contractManifestV3()` adds multipart file fields and adds cross-part duplicate
checks and file/body collisions. The matching `...Json()` methods return
deterministic pretty-printed JSON ending in a newline. Routes are sorted by path
and method, fields and object properties by name; operation ids derive
deterministically from method and path when omitted. Only typed routes with
explicit contracts are exported; raw routes and `HEAD`/`OPTIONS` routes are
excluded. `GET` body contracts, non-2xx success statuses, non-JSON response media
types, structured body formats in generated manifests, files before v3, and
duplicate operation ids or input field names are
reported as `ContractError`. `Server.routeMetadata()` exposes the declared
method, path, operation id, name, summary, description, and tags for contract
routes. OpenAPI generation, security scheme export, and raw Standard JSON Schema
support build on this contract model.

## OpenAPI 3.1

Explicit route contracts export OpenAPI with `server.openapi(info?)` and
`server.openapiJson(info?)`. The document follows Keldstone's contract surface:
OpenAPI 3.1.0, sorted paths, parameters from path/query/header/cookie fields,
constraint mappings, request-body media types, declared success responses,
`400`/`default` Problem Details, Problem Details components, global tags, and
explicit security schemes and requirements.

```ts
import {
  OpenApiInfo,
  OpenApiSecurityScheme,
} from "keldstone-node";

const info = new OpenApiInfo("Things API", "2.0.0")
  .description("Test API")
  .securityScheme("bearerAuth", OpenApiSecurityScheme.bearer())
  .securityScheme(
    "apiKeyAuth",
    OpenApiSecurityScheme.apiKey("x-api-key", "header"),
  );

const api = server.openapi(info);
server.get("/openapi.json", api.handler());
```

`OpenApiInfo` defaults to title `Keldstone API` and version `1.0.0`;
`OpenApiSecurityScheme` provides `bearer`, `basic`, `apiKey`, `oauth2`,
`openIdConnect`, and `raw` factories. Route contracts declare `security` as OR
alternatives of scheme-name objects, with scopes as arrays; each named scheme
must be defined in `OpenApiInfo`. Security schemes are exported under
`components.securitySchemes`. Route security requirements with no schemes,
unknown schemes, duplicate schemes, duplicate operation ids, and multipart file
fields without a multipart body fail with `OpenApiError`.

Parameters set `required` from path/non-path field optionality. Constraint
mapping uses `minimum`/`maximum`, `pattern`, `format`, `enum` (`in`; optional
non-repeated fields also allow `null`), `minLength`/`maxLength` for scalar
fields, and `minItems`/`maxItems` for repeated fields. JSON request bodies use
`application/json`, URL-encoded forms use
`application/x-www-form-urlencoded`, and multipart forms use
`multipart/form-data`; file fields become binary strings or arrays of binary
strings and are combined with text fields through `allOf`. The declared success
response uses the contract media type and body schema.

`OpenApi` exposes `document`, `json`, `toJsonPretty()`, `response()`, and
`handler()` for serving the generated JSON.

`OpenApiDocs` serves the HTML viewer for an OpenAPI URL:

```ts
import { OpenApiDocs } from "keldstone-node";

server.get("/docs", new OpenApiDocs("/openapi.json").handler());
server.get("/scalar", OpenApiDocs.scalar("/openapi.json").handler());
server.get("/redoc", OpenApiDocs.redoc("/openapi.json").handler());
server.get("/swagger", OpenApiDocs.swaggerUi("/openapi.json").handler());
```

The default viewer is self-contained, fetches the spec URL, and displays
operation metadata, parameters, and responses. `OpenApiUi` and the
`OpenApiDocs.scalar`, `scalarWithScript`, `redoc`, `redocWithScript`,
`swaggerUi`, and `swaggerUiWithAssets` presets load upstream Scalar, ReDoc, or
Swagger UI bundles from the default CDN or custom asset URLs. `scriptIntegrity`
and `styleIntegrity` add Subresource Integrity metadata with
`crossorigin="anonymous"`; `nonce` adds a CSP nonce to generated script and
style tags. URLs are HTML-escaped and JSON-encoded safely for inline scripts.
External viewer assets require their origins in the application's CSP policy.
`OpenApiDocs` also exposes `html()`, `response()`, and `handler()`.

Node manifests are consumed by `keldstone-client-gen`; the Node client e2e test
uses the same shared `complexManifest` fixture as the Rust e2e test and runs the
generated TypeScript client against a Node contract server. Raw JSON Schema and
`standardJsonSchema()` documents are accepted for route contracts and preserved
in OpenAPI.

## ACME certificate provisioning

`AcmeProvisioner` implements HTTP-01 provisioning with account credentials,
JWS-request signing, order/finalization polling, and a raw challenge route:

```ts
import {
  ACME_HTTP01_ROUTE,
  AcmeProvisioner,
  createServer,
} from "keldstone-node";

const server = createServer({ https: { cert: "", key: "" } });
const acme = new AcmeProvisioner({
  directoryUrl: "https://acme-v02.api.letsencrypt.org/directory",
  domains: ["app.example.com"],
  contacts: ["mailto:ops@example.com"],
  termsOfServiceAgreed: true,
  installCertificate: (certificate, privateKey) => {
    server.setSecureContext({ cert: certificate, key: privateKey });
  },
});

server.raw("GET", ACME_HTTP01_ROUTE, acme.challengeHandler());
await server.listen({ host: "0.0.0.0", port: 443 });
const issued = await acme.provision();
```

Terms-of-service agreement is explicit. Domains must be nonempty, contain no
whitespace, and must not be wildcards (HTTP-01 cannot validate wildcards).
Directory and endpoint URLs require HTTPS unless `allowInsecureHttp` is set for
local tests. `provision()` returns the PEM chain, private key, and Node-shaped
account credentials JSON that can be passed back as `accountCredentials` to
reuse the account. The challenge map is cleared after every provision attempt.
Renewal scheduling, account storage, and port-80 listener management remain
application responsibilities. Native listeners can supply an
`installCertificate` callback that calls the addon's `reloadCertificate`.

## CLI and project scaffolding

The package exposes a `keldstone-node` CLI:

```sh
keldstone-node new my-api
keldstone-node new my-site --template web
keldstone-node new my-app --template full
keldstone-node routes contract-manifest.json
keldstone-node openapi openapi.json --out openapi.pretty.json
keldstone-node client contract-manifest.json src/client.ts
keldstone-node dev
```

`new` refuses to overwrite an existing directory and writes a runnable
TypeScript project with `package.json`, `tsconfig.json`, `src/app.ts`,
`src/server.ts`, a manifest/OpenAPI exporter, README, Dockerfile, and ignore
files. The `api` template provides health and typed JSON routes; `web` adds a
`public/` static mount; `full` adds sessions, an HTML page, and a SQL/Redis
session-store placeholder. `routes` reads contract manifests or OpenAPI 3.1 and
prints method/path/operation/summary rows. `openapi` validates OpenAPI 3.1 and
writes deterministic pretty JSON (stdout or `--out`). `client` delegates to
`KELDSTONE_CLIENT_GEN`, local `node_modules/.bin/keldstone-client-gen`, or the
generator on `PATH`. `dev` forwards to the project's `npm run dev` script.

## Native-engine transport spike

The 0.5 native-engine spike lives in two pieces:

- `Server.createNativeDispatcher(options?)` compiles the route table and returns
  a request dispatcher that runs the complete TypeScript application pipeline
  (routing, middleware, validation, contracts, response shaping, and tracing).
- `crates/keldstone-node-native` is a fresh N-API crate whose Rust listener parses
  HTTP requests and forwards them to that dispatcher. It does not contain a
  route table or application decoding.

The current prototype covers cleartext HTTP/1.1, native TLS, prior-knowledge
h2c, and secure HTTP/2 with ALPN HTTP/1.1 fallback. Request and response bodies
are buffered by default and can be streamed when both the native listener and
dispatcher opt in. Native TLS takes separate `cert` and `key` PEM strings in the
native listen options, not Node `https` options; pass `scheme: "https"` to
`createNativeDispatcher` for TLS and secure HTTP/2 so contexts, security
headers, and cookies see the correct scheme. `http2: true` enables ALPN HTTP/2
with TLS or prior-knowledge h2c without TLS. `http3: true` requires a native TLS
configuration and enables HTTP/3 over QUIC on the same address; `earlyData: true`
allows safe-method 0-RTT early data when HTTP/3 is enabled. There is no
Node-built-in HTTP/3 client in the test environment, so the addon option and
listener startup are covered by tests while end-to-end HTTP/3 request coverage
remains on the 1.0 native certification list.

Native TLS options also cover `sni` entries (`{ name, cert, key }` for exact
names or single-label wildcards), `clientCa` for required client certificates
(mTLS), and a DER `ocsp` response attached to the default certificate. The
addon exposes `reloadCertificate(server, cert, key, ocsp?)`,
`reloadSniCertificate(server, name, cert, key)`, `removeSniCertificate`,
`setOcspResponse`, and `clearOcspResponse` for rotation without restarting the
listener. Keldstone does not fetch or validate OCSP responses; the caller supplies
DER bytes. The native addon test verifies stapling with `openssl s_client
-status` (`Cert Status: good`); Node-native listeners staple the same fixture
through the `ocspResponse` server option. ACME provisioning is available
through `AcmeProvisioner` and can install into either Node-native or native
TLS contexts.

Request streaming uses `requestStreaming: true` on the native listener and a
`requestStreaming.readChunk(id)` dispatcher hook; the addon exports the
corresponding async `requestChunk(id)` function. The engine's bounded request
body channel backpressures the peer while raw routes consume `ctx.bodyStream`
and buffered/typed routes pull the same chunks through their normal body
readers. The request body map is released at end-of-body, on dispatch errors, or
after a buffered response. Combined request-streaming plus response-streaming
lifecycle cleanup is still being hardened.

Response streaming uses the native addon's `streamChunk`, `streamEnd`, and
`streamAbort` functions through dispatcher hooks and `streaming: true` on the
listener. The bridge resolves a streaming head on the first chunk, then forwards
subsequent chunks into a bounded Rust response stream instead of buffering. The
listener's `capacity` option sets the per-stream buffer (default 32, clamped to
1–4096); `streamChunk` reports accepted (1), full (0), or closed (-1), and the
TypeScript dispatcher queues and waits for a `drain` event when the buffer is
full. Streamed request handoff and client-disconnect cancellation are still
pending. Build and exercise it with:

```sh
cargo build -p keldstone-node-native
pnpm --filter keldstone-node test:native
```

The native transport is not shipped or loaded by default. Client-disconnect
cancellation, combined streaming lifecycle cleanup, Node-side HTTP/3 request
coverage, optional prebuilt packaging, ACME provisioning, protocol suites, and
dedicated-host performance gates are still pending for the 0.5 spike. A
shared-host smoke
measurement is recorded in
[the native-engine spike report](../benchmarks/results/2026-12-26-native-engine-spike-smoke.md);
the prototype trails the Node-native and Fastify `/json` baselines on that
shared host. The [pinned five-trial gate report](../benchmarks/results/2026-12-26-native-engine-spike-pinned.md)
records the same result. The pure-TypeScript runtime remains the default and
portable fallback.

## Testing helpers

Testing helpers drive a real loopback listener through the configured transport:

```ts
import { createServer, TestServer } from "keldstone-node";

const server = createServer();
server.get("/json", () => json({ ok: true }));

const testServer = await TestServer.start(server);
const response = await testServer.get("/json").header("x-test", "yes").send();
console.log(response.status, response.json());

const client = createServer().testClient(); // constructor equivalent
await client.get("/json").send();
await client.close();
await testServer.shutdown();
```

`TestClient` starts the listener lazily on `start()` or the first request and
supports `request(method, target)` plus `get`, `post`, `put`, `patch`, `delete`,
`head`, and `options`. Request builders add repeated headers with `header()`,
set raw bytes with `body()`, serialize JSON with `json()` (defaulting the
content type), and run with `send()`. `TestServer.start(server)` starts
immediately on `127.0.0.1:0` and exposes `address`, `host`, `port`, `transport`,
`baseUrl`, delegated request helpers, and `shutdown()`/`close()`. The same
helpers are available as `server.testClient(options)` and
`createTestClient(server, options)`.

`TestResponse` exposes `status`, `statusCode`, lower-case `headers`, `header()`
for the first value, `headerValues()` for all values, the raw `body` Buffer,
`text()`, and `json()`. Response bodies are collected without automatic
decompression. The client follows the server transport (`http`, `https`,
`h2c`, or `http2`) and skips TLS certificate verification for loopback test
listeners. `ListenResult.transport` reports the selected transport, and
`client.info` exposes the bound listener information after startup.

## Rate limiting

Rate limiting is configured app-wide with one policy or an array of policies:

```ts
const server = createServer({
  rateLimit: [
    {
      limit: 100,
      windowMs: 60_000,
      algorithm: "sliding-window-counter",
      keyHeader: "x-api-key",
      maxEntries: 4096,
    },
    {
      limit: 10,
      windowMs: 1_000,
      algorithm: "fixed-window",
    },
  ],
});
```

Policies run before routing and before session loading. Keys use the configured
`keyHeader` when present and non-empty, otherwise the effective client IP
resolved from trusted proxies. The default algorithm is `fixed-window`;
`sliding-window-counter` and `token-bucket` are also available. The memory
backend remembers at most `maxEntries` keys (default 4096), expires buckets
after their window, and evicts the oldest key at capacity. An optional custom
`RateLimitStore` receives `decide(key, algorithm, limit, windowMs)`. Store
unavailable errors fail open without rate-limit headers; unsupported-algorithm
errors return a sanitized 500 response.

Allowed responses carry `RateLimit-Limit`, `RateLimit-Remaining`, and
`RateLimit-Reset`. Rejected requests receive 429 Problem Details with detail
`rate limit exceeded; retry later`, the same headers, and `Retry-After` set to
the reset seconds. Multiple policies are evaluated in order, and the last
evaluated policy's headers are reported. Rate limiting does not currently apply
to WebSocket upgrade requests.

## WebSockets

Register WebSocket routes separately from the HTTP route table. HTTP/1.1
upgrades work on all transports; with `http2: true` (h2c or secure HTTP/2) the
same routes also accept RFC 8441 extended-CONNECT streams:

```ts
const server = createServer();
server.websocket(
  "/ws/{id}",
  (socket, ctx) => {
    socket.on("message", (data) => {
      socket.send(`${ctx.params.id}:${data.toString()}`);
    });
  },
  {
    protocols: ["chat", "superchat"],
    perMessageDeflate: true,
    maxPayloadBytes: 16 * 1024 * 1024,
    idleTimeoutMs: 60_000,
    heartbeatIntervalMs: 20_000,
  },
);
```

The handler receives the `ws` WebSocket instance and a context with `method`,
`path`, `params`, `query`, `rawQuery`, `headers`, `cookies`, `accepted`,
`locals`, `requestId`, `clientIp`, `peerIp`, `scheme`, `signal`, `session`,
`cookieJar`, `csrfToken`, `flash`, `auth`, `principal`, and `cancellation`.
Routes can be mounted under groups with `group.websocket(...)`; the same path
may serve both HTTP and WebSocket requests. WebSocket registrations use a
separate route table and are validated at listen time.

Subprotocols are selected in server preference order from the client's offered
list. `perMessageDeflate` is off by default and enables RFC 7692 negotiation
with default message limits. `maxPayloadBytes` defaults to 16 MiB.
`heartbeatIntervalMs` sends periodic pings, and `idleTimeoutMs` closes the
connection with code 1001 when no frame arrives within the interval. Server
shutdown terminates active WebSocket connections.

HTTP/1.1 handshakes require GET, `Connection: Upgrade`, `Upgrade: websocket`,
WebSocket version 13, one valid 16-byte `Sec-WebSocket-Key`, and no body.
HTTP/2 handshakes use `:method CONNECT`, `:protocol websocket`, and version 13;
successful responses use `:status 200` and no `Sec-WebSocket-Accept`.
`perMessageDeflate` negotiates and compresses HTTP/2 frames through the same
WebSocket implementation. Rejections use Problem Details: 405 with `Allow: GET`
for wrong methods, 426 with `Sec-WebSocket-Version: 13` for wrong versions, and
400 for invalid handshakes.

WebSocket upgrades run application, group, and route `middleware` before the
handshake. Middleware can reject with a normal Problem Details response, set
headers on an accepted handshake, populate `locals`/`principal`, and use the
session, CSRF, flash, auth, and cookie-jar context. A session issued during the
upgrade is persisted and attached as `Set-Cookie` on the handshake; session
changes made by the WebSocket handler are persisted when the socket closes.
WebSocket routes do not run the server-level rate-limit, CORS, security
header, metrics, or tracing layers; those apply to HTTP requests.

## Timeouts, cancellation, and backpressure

A matched request receives a deadline from `requestTimeoutMs`. When it expires,
the adapter aborts the lazily created `AbortSignal` and answers 504 unless a
response has already been sent. Handlers should observe `ctx.signal` for long
asynchronous work to stop promptly. A synchronous handler blocks Node's main
thread and therefore cannot observe cancellation until it returns.

When a handler first accesses `ctx.signal`, the adapter installs listeners for
client abort and response close. A client disconnect then marks the request
aborted and aborts that signal. Peer FIN after a complete request is not
treated as an abort because it may be a half-close while the client still
waits for the response ([ADR 0006](adr/0006-peer-disconnect.md)); reset and
abort detection is provided by Node's HTTP connection handling. If the handler
never accesses `ctx.signal`, there is no handler-visible cancellation event.
This fallback is stronger than the rejected bridge for resets and aborted
requests, but it is still not a general-purpose cancellation runtime.

`maxInFlight` bounds matched requests being handled concurrently. A request
that arrives while the bound is full receives 503 Problem Details. The adapter
does not queue JavaScript handlers behind a native queue; Node's event loop
and socket layer provide the surrounding scheduling.

For Rust-style app, group, or route limits, use the middleware helpers:
`concurrencyLimit({ maxConcurrent, queueTimeoutMs? })` shares permits and
returns 503 with `Retry-After: 1` when full (optionally waiting briefly for a
permit), `timeout(ms)` returns 504 and cancels a cooperative cancellation token
when one is enabled, and `bodyLimit(bytes)` rejects declared oversized lengths
and buffered bodies with 413. Streaming bodies without `Content-Length` remain
bounded by their route/body-stream limit. `server.use(...)`, `group.use(...)`,
and route `middleware: [...]` place these wrappers at the same tiers as their
Rust counterparts.

## Performance gate

The gate compares the public adapter's reference JSON workload with the
recorded Fastify 5 baseline on the same reference bytes, host, and harness.
The M5 gate followed the ADR 0004 fallback path:

- the raw N-API bridge and the first TypeScript wrapper missed the gate;
- the bounded bridge redesign (direct Promise return instead of the
  `complete` call) also missed;
- the adapter was moved to the Node-native foundation accepted in
  [ADR 0010](adr/0010-node-adapter-node-native-fallback.md).

The final measurements, including the bridge attempts and the Node-native
target-path optimizations, are recorded in the
[M5 gate report](../benchmarks/results/2026-12-25-m5-node-adapter-gate.md).
The final five-trial pinned run recorded 82,607 req/s and 1.509 ms p99 for the
adapter against 69,950 req/s and 1.749 ms p99 for Fastify on the reference
JSON workload. A follow-up seven-trial run under explicit per-process
CPU/memory ceilings found parity: 71,832 vs 70,149 req/s, p99 1.701 vs
1.743 ms, and a paired median throughput ratio of 100.3%. The earlier 18%
margin was host variance. See the
[resource-capped recheck](../benchmarks/results/2026-12-26-m5-node-adapter-resource-capped.md).
The development host was shared and both reports record substantial run-to-run
variance; this is not a dedicated-host performance claim. The more controlled
protocol is:

```sh
SERVER_CPU_QUOTA=100% SERVER_MEMORY_MAX=512M \
LOADGEN_CPU_QUOTA=400% LOADGEN_MEMORY_MAX=1G \
SERVER_CPUS=2 LOADGEN_CPUS=8-11 WORKLOADS=json TRIALS=7 DURATION=5s WARMUP=5s \
  OHA=/path/to/oha SERVERS="adapter fastify" \
  benchmarks/scripts/run-baselines.sh
```

Set `KELDSTONE_NODE_ASYNC_HANDLERS=0` to measure the synchronous handler path.
The experimental `bridge` server uses `KELDSTONE_NODE_ASYNC_HANDOFF=1` to return
Promises; it is not shipped with the adapter.

The TLS/HTTP2 follow-up has separate pre-registered HTTPS HTTP/1.1 and secure
HTTP/2 gates (`adapter-tls`/`fastify-tls` and `adapter-h2`/`fastify-h2`) in
[the TLS/HTTP2 protocol](../benchmarks/tls-http2-performance-protocol.md).
Their baselines and runner are present; dedicated-host runs are pending and
no HTTPS/HTTP2 parity claim is made.

## Packaging

`keldstone-node` 0.3.0-experimental.0 is an ESM package for Node.js 22 or later. Its npm payload is
the compiled `dist` directory. It has no native binary, no N-API dependency, and
no platform-package matrix to publish; see ADR 0010. The separate optional
`keldstone-node-native` package carries the preview native-engine addon loader
and release build/prepack flow. Publish platform-specific prebuilt packages
during release; the loader resolves explicit paths,
`KELDSTONE_NODE_NATIVE_ADDON`, a bundled binary, or installed platform packages.

## Current limitations

These describe `keldstone-node` 0.3.0-experimental.0. Node-native
application/contract parity is implemented; dedicated-host performance
certification remains deferred for the experimental channel and no performance
claim is made. The [parity roadmap](node-parity-roadmap.md) tracks the path to
1.0.

- Request bodies are buffered by default; raw routes and uncompressed multipart
  forms can stream, and encoded raw/multipart streams decode incrementally.
  Typed buffered bodies remain buffered. Streaming responses, SSE, content
  negotiation, CORS, security headers, trusted-proxy resolution, static files,
  cookie jars, sessions, CSRF, flash messages, cooperative cancellation tokens,
  rate limiting, auth extractors, principals, authorization guards, health
  checks, Prometheus metrics, request tracing, response caching, idempotency,
  explicit route contracts and manifest exports, OpenAPI 3.1 generation, OpenAPI
  HTML docs viewers, testing helpers, WebSocket routes over HTTP/1.1 and
  HTTP/2 extended CONNECT with compression and upgrade middleware/session
  context, buffered and streaming response compression,
  buffered/streaming request decompression, and HTTP/1.1/HTTP/2 request and
  response trailers are available. HTTP/3 trailer coverage and native-engine
  HTTP/2 WebSocket forwarding remain documented exceptions.
- The HTTP stack is Node's. Strict Rust-engine protocol details (custom header
  limits, engine timeout phases, parser error codes, HTTP/1.0 edge behavior)
  do not carry over to this adapter.
- TLS and HTTP/2 use Node's built-in servers and OpenSSL/HTTP/2 stack. Rust
  engine limits, h2spec behavior, and timeout-phase details do not carry over.
- Cleartext HTTP/2 is prior-knowledge h2c only; secure HTTP/2 enables HTTP/1.1
  fallback. HTTP/2 pseudo-headers are not exposed in `ctx.headers`.
- Node-native TLS rotation uses `setSecureContext`; the native addon exposes
  its own reload APIs. SNI/wildcard convenience is available through
  `createSniCallback` or the addon `sni` option.
- Node routes export explicit contract manifests that generated clients can
  consume; routes without `contract` metadata are not inferred automatically.
- Validator-specific issue codes and formats are normalized to `missing`,
  `duplicate`, `invalid`, `invalid_value`, `invalid_encoding`, `invalid_json`,
  or `invalid_body`, with messages and pointers kept.
- The experimental N-API bridge in `crates/keldstone-node` is not a supported
  shipping surface.
