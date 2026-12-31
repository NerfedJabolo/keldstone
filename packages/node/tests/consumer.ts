import { z } from "zod";

import {
  createServer,
  Health,
  HttpError,
  idempotency,
  json,
  lastEventId,
  Metrics,
  OpenApiDocs,
  OpenApiInfo,
  OpenApiSecurityScheme,
  OpenApiUi,
  problem,
  sse,
  SseEvent,
  SseEventLog,
  stream,
  text,
  withHeaders,
  type HttpsOptions,
  type Middleware,
  Principal,
  requireAuthenticated,
  requireRole,
  requireScope,
  responseCache,
  TestServer,
  UploadedFile,
} from "../dist/index.js";

const metrics = new Metrics();
const server = createServer({
  bodyLimitBytes: 1024,
  streamRequestBodies: true,
  compression: { minSize: 1024, encodings: ["gzip", "br"] },
  requestDecompression: { maxBodyBytes: 1024 * 1024 },
  cors: {
    origins: ["https://app.example"],
    methods: ["GET", "POST"],
    allowedHeaders: ["content-type"],
    exposedHeaders: ["x-request-id"],
    allowCredentials: true,
    maxAgeSeconds: 600,
  },
  securityHeaders: {
    contentSecurityPolicy: "default-src 'self'",
    headers: { "x-extra": "yes" },
  },
  trustedProxies: { loopback: true, cidrs: ["10.0.0.0/8"] },
  cookies: {
    signingKey: Buffer.alloc(64, 1),
    privateKey: Buffer.alloc(64, 2),
    previousPrivateKeys: [Buffer.alloc(64, 3)],
  },
  sessions: {
    key: Buffer.alloc(64, 4),
    ttlMs: 60_000,
    sliding: true,
    cookieName: "sid",
    sameSite: "lax",
  },
  csrf: { headerName: "x-csrf-token" },
  flash: { maxMessages: 8, maxMessageBytes: 4096 },
  cancellation: true,
  rateLimit: {
    limit: 100,
    windowMs: 60_000,
    algorithm: "sliding-window-counter",
    keyHeader: "x-api-key",
  },
  metrics,
  requestId: { header: "x-request-id", trustIncoming: true, generate: () => "id" },
});
const traceMiddleware: Middleware = async (ctx, next) => {
  const requestId: string | undefined = ctx.requestId;
  ctx.locals.set("trace", requestId);
  return withHeaders(await next(), { "x-test": "yes" });
};
server.use(traceMiddleware);
server.group("/api", (api) => {
  api.use(traceMiddleware);
  api.get("/grouped/{id}", {
    params: z.object({ id: z.coerce.number() }),
    guards: [
      (ctx) => {
        const id: number = ctx.params.id;
        void id;
      },
    ],
    handler: (ctx) =>
      json({
        id: ctx.params.id,
        local: ctx.locals.get("trace"),
        requestId: ctx.requestId,
      }),
  });
});
server.raw("POST", "/streamed", async (ctx) => {
  const stream = ctx.bodyStream;
  if (stream === undefined) {
    return json({ bytes: 0 });
  }
  for await (const _chunk of stream) {
    // consume
  }
  return json({ bytes: stream.bytesRead });
}, { streamRequestBodies: true });
server.use(
  idempotency({
    ttlMs: 60_000,
    headerName: "idempotency-key",
    methods: ["POST", "PATCH"],
  }),
);
server.use(
  responseCache({
    ttlMs: 10_000,
    varyHeaders: ["accept-language"],
    credentialHeaders: ["x-tenant-token"],
    cacheAuthenticated: false,
  }),
);
server.use(async (ctx, next) => {
  if (ctx.headers["x-user"] === "admin") {
    ctx.principal = new Principal("admin", {
      roles: ["admin"],
      scopes: ["read"],
    });
  }
  return next();
});
server.get("/auth", {
  guards: [
    requireAuthenticated({ challenge: "Bearer" }),
    requireRole("admin", { challenge: "Bearer" }),
    requireScope("read"),
  ],
  handler: (ctx) => {
    const token = ctx.auth.bearer().token;
    const subject: string | undefined = ctx.principal?.subject;
    return json({ token, subject });
  },
});
server.websocket("/ws/{id}", (socket, ctx) => {
  const id: string = ctx.params.id;
  socket.on("message", (data) => {
    socket.send(`${id}:${data.toString()}`);
  });
}, {
  protocols: ["chat"],
  perMessageDeflate: true,
  maxPayloadBytes: 1024,
  idleTimeoutMs: 60_000,
  heartbeatIntervalMs: 20_000,
});
server.group("/v1", (group) => {
  group.websocket("/events", (socket) => {
    socket.send("ok");
  });
});
server.serveStatic("/assets", {
  root: ".",
  index: ["index.html"],
  pathParameter: "path",
  spaFallback: true,
  precompressed: true,
  directoryListing: true,
  cacheControl: "public, max-age=60",
});
server.post("/limited", {
  bodyLimitBytes: 1024,
  handler: (ctx) => {
    const cancelled: boolean = ctx.cancellation?.isCancelled() ?? false;
    return json({ cancelled });
  },
});
server.get("/csrf", (ctx) => {
  const token: string | undefined = ctx.csrfToken;
  const flash = ctx.flash;
  const messages: string[] = flash?.messages() ?? [];
  return json({ token, messages });
});
server.get("/session", (ctx) => {
  const session = ctx.session;
  if (session === undefined) {
    return json({ value: null });
  }
  session.set("value", "stored");
  const value: unknown = session.get("value");
  return json({ value, id: session.id });
});
const openApiInfo = new OpenApiInfo("Consumer API", "1.0.0")
  .description("Typecheck fixture")
  .securityScheme("bearerAuth", OpenApiSecurityScheme.bearer());
const openApi = server.openapi(openApiInfo);
const openApiJson: string = server.openapiJson(openApiInfo);
const openApiDocs = new OpenApiDocs(
  "/openapi.json",
  OpenApiUi.scalarWithScript("https://assets.example/scalar.js"),
).nonce("csp-nonce");
void openApi;
void openApiJson;
void openApiDocs;
server.serveLiveness("/live");
server.serveReadiness(
  "/ready",
  new Health().check("database", () => true),
);
server.get("/metrics", metrics.handler());
server.get("/contract", {
  contract: {
    operationId: "getContract",
    summary: "Contract route",
    tags: ["contracts"],
    input: {
      query: [
        {
          name: "q",
          optional: true,
          schema: { kind: "string" },
          constraints: [{ kind: "min_length", value: 2 }],
        },
      ],
    },
    response: { status: 200, body: { kind: "string" } },
  },
  handler: () => text("ok"),
});
server.get("/cookie", (ctx) => {
  const jar = ctx.cookieJar;
  if (jar === undefined) {
    return json({ value: null });
  }
  jar.addSigned("signed", "hello", { path: "/", httpOnly: true });
  jar.addPrivate("private", "secret", { path: "/", httpOnly: true });
  const value: string | undefined = jar.getSigned("signed");
  return json({ value: value ?? null });
});
server.get("/who", (ctx) => {
  const scheme: "http" | "https" = ctx.scheme;
  const clientIp: string | undefined = ctx.clientIp;
  const peerIp: string | undefined = ctx.peerIp;
  return json({ scheme, clientIp, peerIp });
});
server.get("/events", () =>
  sse(
    (async function* () {
      yield new SseEvent("hello", { id: "1", event: "message" });
    })(),
    { keepAliveMs: 15_000 },
  ),
);
const replayLog = new SseEventLog(10);
const replayEntry: string | undefined = replayLog.push("hello").id;
const lastId: string | undefined = lastEventId({ "last-event-id": "1" });
void replayEntry;
void lastId;
server.get("/stream", () =>
  stream(
    (async function* () {
      yield "hello";
    })(),
    { headers: { "content-type": "text/plain" } },
  ),
);
server.raw("GET", "/raw/{id}", (ctx) => {
  const id: string = ctx.params.id;
  const rawQuery: string | undefined = ctx.rawQuery;
  return json({ id, rawQuery, body: ctx.body });
});
server.fallback((ctx) => json({ missing: ctx.path }, { status: 404 }));
server.methodNotAllowed((ctx) => {
  const allowed: readonly string[] | undefined = ctx.allowed;
  return json({ allowed }, { status: 405 });
});
server.group("/raw-group", (api) => {
  api.raw("GET", "/ping", () => "pong");
});
server.post("/negotiated", {
  consumes: "application/json",
  produces: ["application/json", "text/plain"],
  body: z.object({ name: z.string() }),
  handler: (ctx) => {
    const accepted: string | undefined = ctx.accepted.bestOf([
      "application/json",
      "text/plain",
    ]);
    return json({ name: ctx.body.name, accepted });
  },
});
server.post("/upload", {
  body: z.object({ note: z.string() }),
  handler: (ctx) => {
    const note: string = ctx.body.note;
    const entry = ctx.files.file;
    if (entry instanceof UploadedFile) {
      const size: number = entry.size;
      return json({ note, size });
    }
    return json({ note });
  },
});
server.status(404, (ctx) => {
  const status: number = ctx.status;
  const requestId: string | undefined = ctx.requestId;
  return withHeaders(ctx.response, {
    "x-status": String(status),
    "x-request-id": requestId ?? "none",
  });
});

server.get("/users/{id}", {
  params: z.object({ id: z.coerce.number() }),
  query: z.object({ verbose: z.coerce.boolean().optional() }),
  handler: (ctx) => {
    const id: number = ctx.params.id;
    const verbose: boolean | undefined = ctx.query.verbose;
    // @ts-expect-error params.id is inferred as a number
    const wrongId: string = ctx.params.id;
    // @ts-expect-error query.verbose is inferred as boolean | undefined
    const wrongVerbose: string = ctx.query.verbose;
    void wrongId;
    void wrongVerbose;
    return json({ id, verbose });
  },
});

server.post("/users", {
  body: z.object({ name: z.string() }),
  handler: async (ctx) => {
    const name: string = ctx.body.name;
    // @ts-expect-error body.name is inferred as a string
    const wrongName: number = ctx.body.name;
    void wrongName;
    return json({ name }, { status: 201 });
  },
});

server.get("/plain/{id}", (ctx) => {
  const id: string = ctx.params.id;
  const query: string | string[] = ctx.query.flag;
  const session: string | undefined = ctx.cookies.session;
  void query;
  void session;
  return text(id);
});

// @ts-expect-error route options require a handler
server.get("/invalid", { query: z.object({}) });

server.get("/headers", {
  headers: z.object({ "x-api-key": z.string() }),
  cookies: z.object({ session: z.string() }),
  handler: (ctx) => {
    const key: string = ctx.headers["x-api-key"];
    const session: string = ctx.cookies.session;
    // @ts-expect-error header values are narrowed by the schema
    const wrongKey: number = ctx.headers["x-api-key"];
    // @ts-expect-error cookie values are narrowed by the schema
    const wrongSession: number = ctx.cookies.session;
    void wrongKey;
    void wrongSession;
    return json({ key, session });
  },
});

server.get("/http-error", () => {
  throw new HttpError(404, "Not Found", "missing");
});
const explicitProblem = problem(409, "Conflict");
void explicitProblem;

const tlsOptions: HttpsOptions = {
  key: Buffer.alloc(0),
  cert: Buffer.alloc(0),
};
const secureServer = createServer({ https: tlsOptions, http2: true });
secureServer.get("/secure", () => text("ok"));

// @ts-expect-error http2 must be a boolean
createServer({ http2: "yes" });
// @ts-expect-error https options must be an object
createServer({ https: "not options" });

const testClient = server.testClient();
const testServerPromise = TestServer.start(server);
void testClient;
void testServerPromise;
