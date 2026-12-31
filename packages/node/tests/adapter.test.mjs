import test from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import http from "node:http";
import http2 from "node:http2";
import https from "node:https";
import {
  createCipheriv,
  createDecipheriv,
  createHash,
  createHmac,
  createPublicKey,
  generateKeyPairSync,
  randomBytes,
  sign as cryptoSign,
  verify as cryptoVerify,
} from "node:crypto";
import { tmpdir } from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import * as zlib from "node:zlib";

import {
  decode as decodeMessagePack,
  encode as encodeMessagePack,
} from "@msgpack/msgpack";
import { z } from "zod";
import WebSocketClient from "ws";

import {
  ACME_HTTP01_ROUTE,
  AcmeError,
  AcmeProvisioner,
  bodyLimit,
  CasbinAuthorizer,
  casbinGuard,
  ContractError,
  concurrencyLimit,
  createServer,
  createSniCallback,
  CREATE_SESSIONS_TABLE_SQL,
  SQL_SESSIONS_TABLE,
  SqlSessionStore,
  formatRequestTrace,
  Health,
  HttpError,
  idempotency,
  JwtError,
  JwtVerifier,
  jwtAuthentication,
  oidcJwtVerifier,
  MAX_PASSWORD_BYTES,
  PasswordError,
  PasswordHasher,
  Principal,
  requireAuthenticated,
  requireRole,
  requireScope,
  json,
  messagePack,
  Metrics,
  msgpack,
  OpenApiDocs,
  OpenApiInfo,
  OpenApiSecurityScheme,
  OpenApiUi,
  openTelemetryTracing,
  REDOC_SCRIPT_URL,
  SCALAR_SCRIPT_URL,
  SWAGGER_UI_CSS_URL,
  SWAGGER_UI_SCRIPT_URL,
  problem,
  MemorySessionStore,
  RateLimitStoreError,
  RedisIdempotencyStore,
  RedisRateLimitStore,
  RedisResponseCacheStore,
  RedisSessionStore,
  raw,
  responseCache,
  redirect,
  lastEventId,
  sse,
  SseEvent,
  standardJsonSchema,
  SseEventLog,
  SseReplayError,
  stream,
  TestServer,
  text,
  timeout,
  withHeaders,
  withTrailers,
  xml,
  yaml,
} from "../dist/index.js";

const TLS_OPTIONS = {
  key: readFileSync(
    new URL("./fixtures/localhost-key.pem", import.meta.url),
  ),
  cert: readFileSync(
    new URL("./fixtures/localhost-cert.pem", import.meta.url),
  ),
};

const SNI_TLS_OPTIONS = {
  key: readFileSync(new URL("./fixtures/sni-key.pem", import.meta.url)),
  cert: readFileSync(new URL("./fixtures/sni-cert.pem", import.meta.url)),
};

const WILDCARD_TLS_OPTIONS = {
  key: readFileSync(new URL("./fixtures/wildcard-key.pem", import.meta.url)),
  cert: readFileSync(
    new URL("./fixtures/wildcard-cert.pem", import.meta.url),
  ),
};

const CLIENT_TLS_OPTIONS = {
  key: readFileSync(new URL("./fixtures/client-key.pem", import.meta.url)),
  cert: readFileSync(new URL("./fixtures/client-cert.pem", import.meta.url)),
};

function opensslStapling(port, certPath) {
  return new Promise((resolve, reject) => {
    const child = spawn(
      "openssl",
      [
        "s_client",
        "-connect",
        `127.0.0.1:${port}`,
        "-servername",
        "localhost",
        "-status",
        "-CAfile",
        certPath,
      ],
      { stdio: ["pipe", "pipe", "pipe"] },
    );
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => {
      stdout += chunk.toString("utf8");
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk.toString("utf8");
    });
    child.on("error", reject);
    child.on("close", (code) => resolve({ code, stdout, stderr }));
    child.stdin.end(
      "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
  });
}

function http2Request(client, options = {}) {
  const method = options.method ?? "GET";
  const path = options.path ?? "/";
  const headers = options.headers ?? {};
  return new Promise((resolve, reject) => {
    const request = client.request({
      ":method": method,
      ":path": path,
      ...headers,
    });
    let responseHeaders;
    const chunks = [];
    request.on("response", (value) => {
      responseHeaders = value;
    });
    request.on("data", (chunk) => {
      chunks.push(Buffer.from(chunk));
    });
    request.on("end", () => {
      resolve({
        status: responseHeaders?.[":status"] ?? 0,
        headers: responseHeaders ?? {},
        body: Buffer.concat(chunks),
      });
    });
    request.on("error", reject);
    if (options.body !== undefined) {
      request.write(options.body);
    }
    request.end();
  });
}

function closeHttp2Session(client) {
  return new Promise((resolve) => {
    client.close(() => resolve());
  });
}

function httpRequest(options) {
  const method = options.method ?? "GET";
  const path = options.path ?? "/";
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port: options.port,
        path,
        method,
        headers: options.headers,
      },
      (response) => {
        const chunks = [];
        response.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
        response.on("end", () => {
          resolve({
            status: response.statusCode ?? 0,
            headers: response.headers,
            body: Buffer.concat(chunks),
          });
        });
        response.on("error", reject);
      },
    );
    request.on("error", reject);
    if (options.body !== undefined) {
      request.write(options.body);
    }
    request.end();
  });
}

function cookieHeaderValue(setCookie) {
  const pair = setCookie.split(";", 1)[0];
  return pair.slice(pair.indexOf("=") + 1);
}

function encryptPrivateCookie(key, name, value) {
  const nonce = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", key, nonce);
  cipher.setAAD(Buffer.from(name, "utf8"));
  const ciphertext = Buffer.concat([
    cipher.update(value, "utf8"),
    cipher.final(),
  ]);
  return Buffer.concat([
    nonce,
    ciphertext,
    cipher.getAuthTag(),
  ]).toString("base64");
}

function decryptPrivateCookie(key, name, sealed) {
  const data = Buffer.from(sealed, "base64");
  const decipher = createDecipheriv(
    "aes-256-gcm",
    key,
    data.subarray(0, 12),
  );
  decipher.setAAD(Buffer.from(name, "utf8"));
  decipher.setAuthTag(data.subarray(data.length - 16));
  return Buffer.concat([
    decipher.update(data.subarray(12, data.length - 16)),
    decipher.final(),
  ]).toString("utf8");
}

function openWebSocket(url, options = {}) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocketClient(url, options);
    const onOpen = () => {
      socket.off("error", onError);
      resolve(socket);
    };
    const onError = (error) => {
      socket.off("open", onOpen);
      reject(error);
    };
    socket.once("open", onOpen);
    socket.once("error", onError);
  });
}

function openWebSocketWithUpgrade(url, options = {}) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocketClient(url, options);
    let upgrade;
    socket.once("upgrade", (response) => {
      upgrade = response;
    });
    const onOpen = () => {
      socket.off("error", onError);
      resolve({ socket, upgrade });
    };
    const onError = (error) => {
      socket.off("open", onOpen);
      reject(error);
    };
    socket.once("open", onOpen);
    socket.once("error", onError);
  });
}

function closeWebSocket(socket) {
  return new Promise((resolve) => {
    if (socket.readyState === WebSocketClient.CLOSED) {
      resolve();
      return;
    }
    socket.once("close", () => resolve());
    socket.close();
  });
}

function nextWebSocketMessage(socket) {
  return new Promise((resolve, reject) => {
    const onMessage = (data, isBinary) => {
      socket.off("error", onError);
      resolve({ data, isBinary });
    };
    const onError = (error) => {
      socket.off("message", onMessage);
      reject(error);
    };
    socket.once("message", onMessage);
    socket.once("error", onError);
  });
}

function staticFixture() {
  const root = mkdtempSync(path.join(tmpdir(), "keldstone-static-"));
  const outside = mkdtempSync(path.join(tmpdir(), "keldstone-outside-"));
  writeFileSync(path.join(root, "hello.txt"), "hello static");
  writeFileSync(path.join(root, "index.html"), "<h1>root index</h1>");
  writeFileSync(
    path.join(root, "hello.txt.br"),
    zlib.brotliCompressSync(Buffer.from("hello static")),
  );
  writeFileSync(
    path.join(root, "hello.txt.gz"),
    zlib.gzipSync(Buffer.from("hello static")),
  );
  mkdirSync(path.join(root, "withindex"));
  writeFileSync(
    path.join(root, "withindex", "index.html"),
    "<h1>with index</h1>",
  );
  mkdirSync(path.join(root, "listdir"));
  mkdirSync(path.join(root, "listdir", "sub"));
  writeFileSync(path.join(root, "listdir", "a b.txt"), "space");
  writeFileSync(path.join(root, "listdir", "<x>.txt"), "html");
  writeFileSync(path.join(root, "listdir", "note.txt"), "note");
  writeFileSync(path.join(outside, "secret.txt"), "secret");
  symlinkSync(path.join(outside, "secret.txt"), path.join(root, "escape.txt"));
  return {
    root,
    cleanup() {
      rmSync(root, { recursive: true, force: true });
      rmSync(outside, { recursive: true, force: true });
    },
  };
}

function httpsRequest(options) {
  const method = options.method ?? "GET";
  const path = options.path ?? "/";
  return new Promise((resolve, reject) => {
    const request = https.request(
      {
        host: "127.0.0.1",
        port: options.port,
        path,
        method,
        headers: options.headers,
        rejectUnauthorized: false,
        agent: false,
        ...(options.tls ?? {}),
      },
      (response) => {
        const certificate =
          typeof response.socket?.getPeerCertificate === "function"
            ? response.socket.getPeerCertificate()
            : undefined;
        const commonName = certificate?.subject?.CN;
        const chunks = [];
        response.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
        response.on("end", () => {
          resolve({
            status: response.statusCode ?? 0,
            headers: response.headers,
            body: Buffer.concat(chunks),
            commonName,
          });
        });
        response.on("error", reject);
      },
    );
    request.on("error", reject);
    if (options.body !== undefined) {
      request.write(options.body);
    }
    request.end();
  });
}

async function withServer(server, run) {
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  try {
    return await run(`http://127.0.0.1:${info.port}`, info);
  } finally {
    await server.close();
  }
}

test("routes, helpers, routing errors, and the frozen route table", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/json", () => json({ message: "hello", items: [1, 2, 3] }));
  server.get("/string", () => "plain");
  server.post("/echo", (ctx) =>
    raw(ctx.body, { headers: { "content-type": "application/octet-stream" } }),
  );
  server.get("/empty", () => undefined);
  server.get("/custom", () =>
    json({ ok: true }, { status: 201, headers: { "x-custom": "yes" } }),
  );
  server.get("/headers", () =>
    json(
      { ok: true },
      {
        headers: {
          "x-repeat": ["a", "b"],
          "content-length": "999",
          connection: "close",
        },
      },
    ),
  );
  server.get("/redirect", () => redirect("/target", 301));
  server.get("/problem", () => problem(409, "Conflict", "already exists"));
  server.get("/users/{id}", (ctx) =>
    json({
      id: ctx.params.id,
      query: ctx.query,
      header: ctx.headers["x-test"],
    }),
  );
  server.get("/files/{*path}", (ctx) => json({ path: ctx.params.path }));
  server.get("/proto", (ctx) =>
    json({
      own: Object.hasOwn(ctx.query, "__proto__"),
      value: ctx.query["__proto__"],
      polluted: ({}).polluted ?? null,
    }),
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/json`);
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "application/json");
    assert.deepEqual(await response.json(), {
      message: "hello",
      items: [1, 2, 3],
    });

    response = await fetch(`${base}/string`);
    assert.equal(response.status, 200);
    assert.equal(
      response.headers.get("content-type"),
      "text/plain; charset=utf-8",
    );
    assert.equal(await response.text(), "plain");

    response = await fetch(`${base}/echo`, {
      method: "POST",
      headers: { "content-type": "application/octet-stream" },
      body: Buffer.from("echo bytes"),
    });
    assert.equal(response.status, 200);
    assert.equal(
      response.headers.get("content-type"),
      "application/octet-stream",
    );
    assert.deepEqual(
      Buffer.from(await response.arrayBuffer()),
      Buffer.from("echo bytes"),
    );

    response = await fetch(`${base}/empty`);
    assert.equal(response.status, 204);
    assert.equal(await response.text(), "");

    response = await fetch(`${base}/custom`);
    assert.equal(response.status, 201);
    assert.equal(response.headers.get("x-custom"), "yes");
    assert.deepEqual(await response.json(), { ok: true });

    response = await fetch(`${base}/headers`);
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-repeat"), "a, b");
    assert.equal(response.headers.get("content-length"), "11");
    assert.deepEqual(await response.json(), { ok: true });

    response = await fetch(`${base}/redirect`, { redirect: "manual" });
    assert.equal(response.status, 301);
    assert.equal(response.headers.get("location"), "/target");
    assert.equal(await response.text(), "");

    response = await fetch(`${base}/problem`);
    assert.equal(response.status, 409);
    assert.equal(
      response.headers.get("content-type"),
      "application/problem+json",
    );
    assert.deepEqual(await response.json(), {
      type: "about:blank",
      title: "Conflict",
      status: 409,
      detail: "already exists",
    });

    response = await fetch(`${base}/users/abc?x=1&x=2&y=a+b`, {
      headers: { "x-test": "yes" },
    });
    assert.deepEqual(await response.json(), {
      id: "abc",
      query: { x: ["1", "2"], y: "a b" },
      header: "yes",
    });

    response = await fetch(`${base}/files/a/b/c`);
    assert.deepEqual(await response.json(), { path: "a/b/c" });

    response = await fetch(`${base}/proto?__proto__=polluted`);
    assert.deepEqual(await response.json(), {
      own: true,
      value: "polluted",
      polluted: null,
    });

    response = await fetch(`${base}/json`, { method: "POST" });
    assert.equal(response.status, 405);
    assert.equal(
      response.headers.get("content-type"),
      "application/problem+json",
    );
    assert.match(response.headers.get("allow") ?? "", /GET/);
    assert.equal((await response.json()).title, "Method Not Allowed");

    response = await fetch(`${base}/missing`);
    assert.equal(response.status, 404);
    assert.equal((await response.json()).title, "Not Found");

    response = await fetch(`${base}/json`, { method: "OPTIONS" });
    assert.equal(response.status, 204);
    assert.match(response.headers.get("allow") ?? "", /HEAD/);
    assert.equal(await response.text(), "");

    response = await fetch(`${base}/json`, { method: "HEAD" });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "application/json");
    assert.equal(await response.text(), "");

    assert.throws(
      () => server.get("/late", () => "no"),
      /route table is frozen/,
    );
    await assert.rejects(server.listen({ port: 0 }), /already been started/);
  });
});

test("route registration rejects invalid targets and validators", { timeout: 5_000 }, () => {
  const server = createServer();
  assert.throws(
    () => server.get("/missing-handler", {}),
    /needs a handler function/,
  );
  assert.throws(
    () =>
      server.get("/bad-params", {
        params: {},
        handler: () => "no",
      }),
    /Standard Schema/,
  );
  assert.throws(
    () =>
      server.post("/bad-body", {
        body: null,
        handler: () => "no",
      }),
    /Standard Schema/,
  );
  assert.throws(
    () => server.route("bad method", "/x", () => "no"),
    /invalid HTTP method/,
  );
});

test("route table validation rejects invalid patterns and conflicts", { timeout: 10_000 }, async () => {
  const invalid = createServer();
  invalid.get("/bad/{name", () => "no");
  await assert.rejects(invalid.listen({ port: 0 }), /invalid route pattern/);

  const duplicate = createServer();
  duplicate.get("/same", () => "one");
  duplicate.get("/same", () => "two");
  await assert.rejects(duplicate.listen({ port: 0 }), /route conflict/);
});

test("route matching keeps Keldstone priority, backtracking, and method rules", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/tree/static/leaf", () => json({ branch: "static" }));
  server.get("/tree/{name}/other", (ctx) =>
    json({ branch: "param", name: ctx.params.name }),
  );
  server.post("/fallback/static/leaf", () => json({ branch: "post" }));
  server.get("/fallback/{name}/leaf", (ctx) =>
    json({ branch: "param", name: ctx.params.name }),
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/tree/static/leaf`);
    assert.deepEqual(await response.json(), { branch: "static" });

    // The static branch cannot complete this path, so matching backtracks to
    // the parameter branch.
    response = await fetch(`${base}/tree/static/other`);
    assert.deepEqual(await response.json(), {
      branch: "param",
      name: "static",
    });

    // A completed static path with a missing method does not fall back to a
    // parameter path that would accept the method.
    response = await fetch(`${base}/fallback/static/leaf`);
    assert.equal(response.status, 405);
    assert.match(await response.text(), /Method Not Allowed/);
  });
});

test("Standard Schema validators filter params, query, and body", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/users/{id}", {
    params: z.object({ id: z.coerce.number().int() }),
    query: z.object({
      tags: z.array(z.string()).optional(),
      limit: z.coerce.number().int().min(1).optional(),
    }),
    handler: (ctx) =>
      json({
        id: ctx.params.id,
        tags: ctx.query.tags ?? [],
        limit: ctx.query.limit ?? null,
      }),
  });
  server.post("/users", {
    body: z.object({ name: z.string().min(2) }),
    handler: (ctx) => json({ name: ctx.body.name }, { status: 201 }),
  });
  const asyncSchema = {
    "~standard": {
      version: 1,
      vendor: "test",
      validate: async (value) =>
        value?.value === "ok"
          ? { value: { value: "validated" } }
          : { issues: [{ message: "must be ok", path: ["value"] }] },
    },
  };
  server.get("/async/{value}", {
    params: asyncSchema,
    handler: (ctx) => json({ value: ctx.params.value }),
  });

  await withServer(server, async (base) => {
    let response = await fetch(
      `${base}/users/42?tags=a&tags=b&limit=2`,
    );
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      id: 42,
      tags: ["a", "b"],
      limit: 2,
    });

    response = await fetch(`${base}/users/not-a-number?limit=0`);
    assert.equal(response.status, 400);
    assert.equal(
      response.headers.get("content-type"),
      "application/problem+json",
    );
    const invalid = await response.json();
    assert.equal(invalid.title, "Bad Request");
    const pointers = invalid.errors.map((issue) => issue.pointer);
    assert.ok(pointers.includes("#/path/id"));
    assert.ok(pointers.includes("#/query/limit"));
    assert.ok(invalid.errors.every((issue) => issue.code === "invalid"));

    response = await fetch(`${base}/users`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: '{"name":"a"}',
    });
    assert.equal(response.status, 400);
    assert.equal((await response.json()).errors[0].pointer, "#/body/name");

    response = await fetch(`${base}/users`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: '{"name":"Grace"}',
    });
    assert.equal(response.status, 201);
    assert.deepEqual(await response.json(), { name: "Grace" });

    response = await fetch(`${base}/users`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "{bad json",
    });
    assert.equal(response.status, 400);
    const malformed = await response.json();
    assert.equal(malformed.errors[0].pointer, "#/body");
    assert.equal(malformed.errors[0].code, "invalid_json");

    response = await fetch(`${base}/async/ok`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { value: "validated" });

    response = await fetch(`${base}/async/no`);
    assert.equal(response.status, 400);
    assert.equal((await response.json()).errors[0].pointer, "#/path/value");
  });
});

test("handler errors are sanitized and timeouts abort the handler signal", { timeout: 15_000 }, async () => {
  const reported = [];
  let aborted = false;
  const server = createServer({
    requestTimeoutMs: 150,
    onError: (error) => reported.push(error),
  });
  server.get("/boom", async () => {
    throw new Error("secret detail");
  });
  server.get("/http-error", () => {
    throw new HttpError(418, "I'm a Teapot", "short and stout");
  });
  server.get("/slow", (ctx) => {
    return new Promise((resolve) => {
      ctx.signal.addEventListener("abort", () => {
        aborted = true;
        resolve(undefined);
      });
    });
  });

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/boom`);
    assert.equal(response.status, 500);
    assert.equal(reported.length, 1);
    assert.equal(reported[0].message, "secret detail");
    const failure = await response.json();
    assert.equal(failure.title, "Internal Server Error");
    assert.equal("detail" in failure, false);

    response = await fetch(`${base}/http-error`);
    assert.equal(response.status, 418);
    assert.equal(reported.length, 1);
    assert.deepEqual(await response.json(), {
      type: "about:blank",
      title: "I'm a Teapot",
      status: 418,
      detail: "short and stout",
    });

    response = await fetch(`${base}/slow`);
    assert.equal(response.status, 504);
    for (let attempt = 0; attempt < 50 && !aborted; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(aborted, true);
  });
});

test("the bounded in-flight limit sheds load with 503", { timeout: 15_000 }, async () => {
  const server = createServer({ maxInFlight: 1 });
  let signalStarted;
  const started = new Promise((resolve) => {
    signalStarted = resolve;
  });
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  server.get("/gate", async () => {
    signalStarted();
    await gate;
    return json({ ok: true });
  });

  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const base = `http://127.0.0.1:${info.port}`;
  try {
    const first = fetch(`${base}/gate`);
    await started;
    const second = await fetch(`${base}/gate`);
    assert.equal(second.status, 503);
    assert.equal(
      second.headers.get("content-type"),
      "application/problem+json",
    );
    assert.equal((await second.json()).title, "Service Unavailable");

    release();
    const firstResponse = await first;
    assert.equal(firstResponse.status, 200);
    assert.deepEqual(await firstResponse.json(), { ok: true });
  } finally {
    release();
    await server.close();
  }
});

test("a client disconnect aborts the handler signal", { timeout: 15_000 }, async () => {
  let aborted = false;
  let startedHandler;
  const started = new Promise((resolve) => {
    startedHandler = resolve;
  });
  const server = createServer({ requestTimeoutMs: 10_000 });
  server.get("/disconnect", (ctx) =>
    new Promise((resolve) => {
      startedHandler();
      ctx.signal.addEventListener(
        "abort",
        () => {
          aborted = true;
          resolve(undefined);
        },
        { once: true },
      );
    }),
  );

  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const base = `http://127.0.0.1:${info.port}`;
  const controller = new AbortController();
  const request = fetch(`${base}/disconnect`, {
    signal: controller.signal,
  }).catch(() => undefined);
  try {
    await started;
    controller.abort();
    await request;
    for (let attempt = 0; attempt < 100 && !aborted; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(aborted, true);
  } finally {
    await server.close();
  }
});

test("HTTPS serves HTTP/1.1 and validates transport options", { timeout: 15_000 }, async () => {
  const server = createServer({ https: TLS_OPTIONS });
  server.get("/json", () => json({ secure: true }));
  server.post("/echo", (ctx) => raw(ctx.body ?? Buffer.alloc(0)));
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  try {
    const jsonResponse = await httpsRequest({
      port: info.port,
      path: "/json",
    });
    assert.equal(jsonResponse.status, 200);
    assert.deepEqual(JSON.parse(jsonResponse.body.toString("utf8")), {
      secure: true,
    });

    const body = Buffer.from("https echo");
    const echoResponse = await httpsRequest({
      port: info.port,
      path: "/echo",
      method: "POST",
      headers: { "content-type": "application/octet-stream" },
      body,
    });
    assert.equal(echoResponse.status, 200);
    assert.deepEqual(echoResponse.body, body);
  } finally {
    await server.close();
  }

  assert.throws(
    () => createServer({ https: null }),
    /https options must be an object/,
  );
  assert.throws(
    () => createServer({ http2: "yes" }),
    /http2 must be a boolean/,
  );
});

test("secure HTTP/2 serves h2 with an HTTP/1.1 fallback", { timeout: 20_000 }, async () => {
  const server = createServer({ https: TLS_OPTIONS, http2: true });
  server.get("/json", () => json({ protocol: "h2" }));
  server.post("/echo", (ctx) =>
    raw(ctx.body ?? Buffer.alloc(0), {
      headers: { "content-type": "application/octet-stream" },
    }),
  );
  server.get("/headers", (ctx) => json(ctx.headers));
  server.get("/filtered", () =>
    json(
      { ok: true },
      {
        headers: {
          "proxy-connection": "keep-alive",
          te: "trailers",
          "x-kept": "yes",
        },
      },
    ),
  );

  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const client = http2.connect(`https://127.0.0.1:${info.port}`, {
    rejectUnauthorized: false,
  });
  try {
    const jsonResponse = await http2Request(client, { path: "/json" });
    assert.equal(jsonResponse.status, 200);
    assert.deepEqual(JSON.parse(jsonResponse.body.toString("utf8")), {
      protocol: "h2",
    });

    const body = Buffer.from("h2 request body without content-length");
    const echoResponse = await http2Request(client, {
      path: "/echo",
      method: "POST",
      headers: { "content-type": "application/octet-stream" },
      body,
    });
    assert.equal(echoResponse.status, 200);
    assert.deepEqual(echoResponse.body, body);

    const headersResponse = await http2Request(client, {
      path: "/headers",
      headers: { "x-test": "yes" },
    });
    const headers = JSON.parse(headersResponse.body.toString("utf8"));
    assert.equal(headers["x-test"], "yes");
    assert.equal(
      Object.keys(headers).some((name) => name.startsWith(":")),
      false,
    );

    const filteredResponse = await http2Request(client, {
      path: "/filtered",
    });
    assert.equal(filteredResponse.status, 200);
    assert.equal(filteredResponse.headers["x-kept"], "yes");
    assert.equal(filteredResponse.headers["proxy-connection"], undefined);
    assert.equal(filteredResponse.headers.te, undefined);

    const fallback = await httpsRequest({
      port: info.port,
      path: "/json",
    });
    assert.equal(fallback.status, 200);
    assert.deepEqual(JSON.parse(fallback.body.toString("utf8")), {
      protocol: "h2",
    });
  } finally {
    await closeHttp2Session(client);
    await server.close();
  }
});

test("prior-knowledge h2c serves cleartext HTTP/2", { timeout: 15_000 }, async () => {
  const server = createServer({ http2: true });
  server.get("/json", () => json({ protocol: "h2c" }));
  server.post("/echo", (ctx) =>
    raw(ctx.body ?? Buffer.alloc(0), {
      headers: { "content-type": "application/octet-stream" },
    }),
  );
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const client = http2.connect(`http://127.0.0.1:${info.port}`);
  try {
    const jsonResponse = await http2Request(client, { path: "/json" });
    assert.equal(jsonResponse.status, 200);
    assert.deepEqual(JSON.parse(jsonResponse.body.toString("utf8")), {
      protocol: "h2c",
    });

    const body = Buffer.from("h2c echo");
    const echoResponse = await http2Request(client, {
      path: "/echo",
      method: "POST",
      body,
    });
    assert.equal(echoResponse.status, 200);
    assert.deepEqual(echoResponse.body, body);
  } finally {
    await closeHttp2Session(client);
    await server.close();
  }
});

test("secure HTTP/2 client reset aborts the handler signal", { timeout: 15_000 }, async () => {
  let aborted = false;
  let startedHandler;
  const started = new Promise((resolve) => {
    startedHandler = resolve;
  });
  const server = createServer({
    https: TLS_OPTIONS,
    http2: true,
    requestTimeoutMs: 10_000,
  });
  server.get("/disconnect", (ctx) =>
    new Promise((resolve) => {
      startedHandler();
      ctx.signal.addEventListener(
        "abort",
        () => {
          aborted = true;
          resolve(undefined);
        },
        { once: true },
      );
    }),
  );

  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const client = http2.connect(`https://127.0.0.1:${info.port}`, {
    rejectUnauthorized: false,
  });
  try {
    const request = client.request({
      ":method": "GET",
      ":path": "/disconnect",
    });
    request.on("error", () => {});
    request.end();
    await started;
    request.close(http2.constants.NGHTTP2_CANCEL);
    for (let attempt = 0; attempt < 100 && !aborted; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(aborted, true);
  } finally {
    await closeHttp2Session(client);
    await server.close();
  }
});

test("groups, middleware, guards, locals, and request ids", { timeout: 15_000 }, async () => {
  const order = [];
  const server = createServer({
    bodyLimitBytes: 8,
    requestId: { header: "x-trace-id" },
  });
  server.use(async (ctx, next) => {
    order.push("app:before");
    ctx.locals.set("trace", ctx.requestId);
    const response = await next();
    order.push("app:after");
    return withHeaders(response, { "x-app": "yes" });
  });
  server.group("/api", (api) => {
    api.use(async (ctx, next) => {
      order.push("group:before");
      const response = await next();
      order.push("group:after");
      return withHeaders(response, { "x-group": "yes" });
    });
    api.get("/users/{id}", {
      middleware: [
        async (ctx, next) => {
          order.push("route:before");
          const response = await next();
          order.push("route:after");
          return withHeaders(response, { "x-route": "yes" });
        },
      ],
      guards: [
        (ctx) => {
          if (ctx.params.id === "blocked") {
            throw new HttpError(403, "Forbidden");
          }
          ctx.locals.set("guard", ctx.params.id);
        },
      ],
      handler: (ctx) =>
        json({
          id: ctx.params.id,
          guard: ctx.locals.get("guard"),
          requestId: ctx.requestId,
          trace: ctx.locals.get("trace"),
        }),
    });
    api.post("/echo", {
      body: z.any(),
      handler: (ctx) =>
        json({ bytes: Buffer.isBuffer(ctx.body) ? ctx.body.length : -1 }),
    });
    api.post("/guard-fail", {
      body: z.any(),
      guards: [
        () => {
          throw new HttpError(409, "Conflict");
        },
      ],
      handler: () => json({ ok: true }),
    });
  });
  server.group("/api", (api) => {
    api.group("/v1", (v1) => {
      v1.get("/ping", () => "pong");
    });
  });

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/api/users/42`, {
      headers: { "x-trace-id": "ignored" },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-app"), "yes");
    assert.equal(response.headers.get("x-group"), "yes");
    assert.equal(response.headers.get("x-route"), "yes");
    const body = await response.json();
    assert.equal(body.id, "42");
    assert.equal(body.guard, "42");
    assert.equal(body.trace, body.requestId);
    assert.match(body.requestId, /^[0-9a-f-]{36}$/);
    assert.equal(response.headers.get("x-trace-id"), body.requestId);
    assert.deepEqual(order, [
      "app:before",
      "group:before",
      "route:before",
      "route:after",
      "group:after",
      "app:after",
    ]);

    order.length = 0;
    response = await fetch(`${base}/api/users/blocked`);
    assert.equal(response.status, 403);
    assert.equal(response.headers.get("x-app"), "yes");
    assert.equal(response.headers.get("x-group"), "yes");
    assert.equal(response.headers.get("x-route"), "yes");
    assert.deepEqual(await response.json(), {
      type: "about:blank",
      title: "Forbidden",
      status: 403,
    });
    assert.deepEqual(order, [
      "app:before",
      "group:before",
      "route:before",
      "route:after",
      "group:after",
      "app:after",
    ]);

    response = await fetch(`${base}/api/v1/ping`);
    assert.equal(response.status, 200);
    assert.equal(await response.text(), "pong");

    response = await fetch(`${base}/api/echo`, {
      method: "POST",
      headers: { "content-type": "text/plain" },
      body: "12345678",
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { bytes: 8 });

    response = await fetch(`${base}/api/echo`, {
      method: "POST",
      headers: { "content-type": "text/plain" },
      body: "123456789",
    });
    assert.equal(response.status, 413);

    response = await fetch(`${base}/api/guard-fail`, {
      method: "POST",
      headers: { "content-type": "text/plain" },
      body: "guard",
    });
    assert.equal(response.status, 409);
    assert.equal(response.headers.get("x-app"), "yes");
    assert.equal(response.headers.get("x-group"), "yes");

    response = await fetch(`${base}/not-found`);
    assert.equal(response.status, 404);
    assert.equal(response.headers.get("x-app"), "yes");
    assert.ok(response.headers.get("x-trace-id"));
  });
});

test("request ids can be fixed or trusted from incoming headers", { timeout: 15_000 }, async () => {
  const server = createServer({
    requestId: {
      header: "x-request-id",
      trustIncoming: true,
      generate: () => "generated-id",
    },
  });
  server.get("/id", (ctx) => json({ id: ctx.requestId }));

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/id`, {
      headers: { "x-request-id": "incoming-id" },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-request-id"), "incoming-id");
    assert.deepEqual(await response.json(), { id: "incoming-id" });

    response = await fetch(`${base}/id`);
    assert.equal(response.headers.get("x-request-id"), "generated-id");
    assert.deepEqual(await response.json(), { id: "generated-id" });
  });
});

test("raw routes, fallback handlers, and method-not-allowed handlers", { timeout: 15_000 }, async () => {
  const server = createServer({ bodyLimitBytes: 64 });
  server.use(async (_ctx, next) =>
    withHeaders(await next(), { "x-app": "yes" }),
  );
  server.raw("POST", "/raw/{id}", (ctx) =>
    json({
      method: ctx.method,
      path: ctx.path,
      version: ctx.version,
      target: ctx.target,
      protocol: ctx.protocol ?? null,
      peerPort: typeof ctx.peerPort,
      id: ctx.params.id,
      query: ctx.query,
      rawQuery: ctx.rawQuery,
      body: ctx.body === undefined ? null : ctx.body.toString("utf8"),
    }),
  );
  server.group("/group", (group) => {
    group.use(async (_ctx, next) =>
      withHeaders(await next(), { "x-group": "yes" }),
    );
    group.raw("GET", "/value", () => "grouped");
  });
  server.fallback((ctx) =>
    json(
      {
        fallback: true,
        path: ctx.path,
        method: ctx.method,
        body: ctx.body === undefined ? null : ctx.body.toString("utf8"),
      },
      { status: 404 },
    ),
  );
  server.methodNotAllowed((ctx) =>
    json(
      {
        allowed: ctx.allowed,
        method: ctx.method,
      },
      { status: 405 },
    ),
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/raw/42?x=1&x=2`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: '{"not":"parsed"}',
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-app"), "yes");
    assert.deepEqual(await response.json(), {
      method: "POST",
      path: "/raw/42",
      version: "1.1",
      target: "/raw/42?x=1&x=2",
      protocol: null,
      peerPort: "number",
      id: "42",
      query: { x: ["1", "2"] },
      rawQuery: "x=1&x=2",
      body: '{"not":"parsed"}',
    });

    response = await fetch(`${base}/group/value`);
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-group"), "yes");
    assert.equal(await response.text(), "grouped");

    response = await fetch(`${base}/raw/42`);
    assert.equal(response.status, 405);
    assert.equal(response.headers.get("allow"), "OPTIONS, POST");
    assert.equal(response.headers.get("x-app"), "yes");
    const methodNotAllowedBody = await response.json();
    assert.deepEqual([...methodNotAllowedBody.allowed].sort(), [
      "OPTIONS",
      "POST",
    ]);
    assert.equal(methodNotAllowedBody.method, "GET");

    response = await fetch(`${base}/missing`, {
      method: "POST",
      headers: { "content-type": "text/plain" },
      body: "fallback body",
    });
    assert.equal(response.status, 404);
    assert.equal(response.headers.get("x-app"), "yes");
    assert.deepEqual(await response.json(), {
      fallback: true,
      path: "/missing",
      method: "POST",
      body: "fallback body",
    });
  });

  const plain = createServer();
  plain.raw("GET", "/plain", () => "plain raw");
  plain.fallback(() => json({ fallback: true }, { status: 404 }));
  plain.methodNotAllowed(() => json({ method: true }, { status: 405 }));
  await withServer(plain, async (base) => {
    let response = await fetch(`${base}/plain`);
    assert.equal(response.status, 200);
    assert.equal(await response.text(), "plain raw");

    response = await fetch(`${base}/missing`);
    assert.equal(response.status, 404);
    assert.deepEqual(await response.json(), { fallback: true });

    response = await fetch(`${base}/plain`, { method: "POST" });
    assert.equal(response.status, 405);
    assert.deepEqual(await response.json(), { method: true });
  });
});

test("status handlers run once over generated, error, and fallback responses", { timeout: 15_000 }, async () => {
  let sawRecursiveHandler = false;
  const server = createServer({ requestId: true });
  server.status(404, async (ctx) => {
    assert.equal(ctx.status, 404);
    return json(
      {
        method: ctx.method,
        path: ctx.path,
        query: ctx.query,
        header: ctx.headers["x-test"],
        requestId: ctx.requestId,
      },
      { status: 404 },
    );
  });
  server.status(500, (ctx) =>
    withHeaders(ctx.response, { "x-status-handler": "500" }),
  );
  server.status(409, () => {
    throw new HttpError(422, "Unprocessable Content");
  });
  server.status(422, () => {
    sawRecursiveHandler = true;
    return json({ recursive: true }, { status: 422 });
  });
  server.get("/fail", () => {
    throw new Error("secret failure");
  });
  server.get("/conflict", () => {
    throw new HttpError(409, "Conflict");
  });

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/missing?x=1`, {
      headers: { "x-test": "present" },
    });
    assert.equal(response.status, 404);
    const body = await response.json();
    assert.equal(body.method, "GET");
    assert.equal(body.path, "/missing");
    assert.equal(body.query, "x=1");
    assert.equal(body.header, "present");
    assert.equal(body.requestId, response.headers.get("x-request-id"));

    response = await fetch(`${base}/fail`);
    assert.equal(response.status, 500);
    assert.equal(response.headers.get("x-status-handler"), "500");
    assert.equal((await response.json()).title, "Internal Server Error");

    response = await fetch(`${base}/conflict`);
    assert.equal(response.status, 422);
    const conflict = await response.json();
    assert.equal(conflict.title, "Unprocessable Content");
    assert.equal(conflict.recursive, undefined);
    assert.equal(sawRecursiveHandler, false);
  });

  const fallbackServer = createServer();
  fallbackServer.fallback(() =>
    json({ fallback: true }, { status: 404 }),
  );
  fallbackServer.status(404, (ctx) =>
    withHeaders(ctx.response, { "x-status-handler": "after-fallback" }),
  );
  await withServer(fallbackServer, async (base) => {
    const response = await fetch(`${base}/missing`);
    assert.equal(response.status, 404);
    assert.equal(response.headers.get("x-status-handler"), "after-fallback");
    assert.deepEqual(await response.json(), { fallback: true });
  });
});

test("URL-encoded forms and cookies are parsed without affecting raw routes", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.post("/form", {
    body: z.object({
      name: z.string(),
      tag: z.array(z.string()).optional(),
    }),
    handler: (ctx) =>
      json({
        body: ctx.body,
        cookies: ctx.cookies,
      }),
  });
  server.post("/form-plain", (ctx) => json(ctx.body));
  server.get("/cookies", (ctx) => json({ cookies: ctx.cookies }));
  server.raw("POST", "/form-raw", (ctx) =>
    json({
      isBuffer: Buffer.isBuffer(ctx.body),
      text: ctx.body?.toString("utf8") ?? null,
    }),
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/form`, {
      method: "POST",
      headers: {
        "content-type": "application/x-www-form-urlencoded; charset=utf-8",
        cookie: "session=abc; theme=dark%20mode",
      },
      body: "name=Ada+Lovelace&tag=a&tag=b",
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      body: { name: "Ada Lovelace", tag: ["a", "b"] },
      cookies: { session: "abc", theme: "dark mode" },
    });

    response = await fetch(`${base}/form-plain`, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: "x=1&x=2&empty=",
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { x: ["1", "2"], empty: "" });

    response = await fetch(`${base}/cookies`, {
      headers: { cookie: "session=abc; theme=dark" },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      cookies: { session: "abc", theme: "dark" },
    });

    response = await fetch(`${base}/form`, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: "name=%E0%A4%A",
    });
    assert.equal(response.status, 400);
    const malformed = await response.json();
    assert.equal(malformed.errors[0].pointer, "#/body");
    assert.equal(malformed.errors[0].code, "invalid_encoding");

    response = await fetch(`${base}/form-raw`, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: "a=1&b=2",
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      isBuffer: true,
      text: "a=1&b=2",
    });
  });
});

test("header and cookie schemas validate and replace handler inputs", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.use((ctx, next) => {
    if (ctx.path === "/auth") {
      ctx.locals.set("rawSession", ctx.cookies.session);
      const rawCookie = ctx.headers.cookie;
      ctx.locals.set("rawCookieHeader", rawCookie);
    }
    return next();
  });
  server.get("/auth", {
    headers: z.object({ "x-api-key": z.string().min(3) }),
    cookies: z.object({ session: z.string().min(2) }),
    handler: (ctx) =>
      json({
        key: ctx.headers["x-api-key"],
        session: ctx.cookies.session,
        rawSession: ctx.locals.get("rawSession"),
        rawCookieHeader: ctx.locals.get("rawCookieHeader"),
      }),
  });
  server.get("/guarded", {
    headers: z.object({ "x-role": z.enum(["admin"]) }),
    cookies: z.object({ session: z.coerce.number() }),
    guards: [
      (ctx) => {
        if (ctx.headers["x-role"] !== "admin") {
          throw new HttpError(403, "Forbidden");
        }
        ctx.locals.set("session", ctx.cookies.session);
      },
    ],
    handler: (ctx) =>
      json({
        role: ctx.headers["x-role"],
        session: ctx.locals.get("session"),
      }),
  });

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/auth`, {
      headers: {
        "x-api-key": "secret-key",
        cookie: "session=abc123",
      },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      key: "secret-key",
      session: "abc123",
      rawSession: "abc123",
      rawCookieHeader: "session=abc123",
    });

    response = await fetch(`${base}/auth`);
    assert.equal(response.status, 400);
    const invalid = await response.json();
    const pointers = invalid.errors.map((issue) => issue.pointer);
    assert.ok(pointers.includes("#/headers/x-api-key"));
    assert.ok(pointers.includes("#/cookies/session"));

    response = await fetch(`${base}/guarded`, {
      headers: {
        "x-role": "admin",
        cookie: "session=42",
      },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      role: "admin",
      session: 42,
    });
  });
});

test("multipart forms decode fields and spool large files", { timeout: 15_000 }, async () => {
  const server = createServer({
    multipartLimits: { memoryThresholdBytes: 4 },
  });
  server.post("/upload", {
    body: z.object({ note: z.string() }),
    handler: async (ctx) => {
      const entry = ctx.files.file;
      if (entry === undefined || Array.isArray(entry)) {
        throw new HttpError(400, "Bad Request", "one file is required");
      }
      const contents = await entry.readAll();
      return json({
        note: ctx.body.note,
        fieldName: entry.fieldName,
        fileName: entry.fileName,
        contentType: entry.contentType,
        size: entry.size,
        spilled: entry.spilled,
        path: entry.path ?? null,
        contents: contents.toString("utf8"),
      });
    },
  });

  await withServer(server, async (base) => {
    const large = new FormData();
    large.append("note", "large file");
    large.append(
      "file",
      new Blob(["hello"], { type: "text/plain" }),
      "a.txt",
    );
    let response = await fetch(`${base}/upload`, {
      method: "POST",
      body: large,
    });
    assert.equal(response.status, 200);
    const largeBody = await response.json();
    assert.equal(largeBody.note, "large file");
    assert.equal(largeBody.fieldName, "file");
    assert.equal(largeBody.fileName, "a.txt");
    assert.equal(largeBody.contentType, "text/plain");
    assert.equal(largeBody.size, 5);
    assert.equal(largeBody.spilled, true);
    assert.equal(typeof largeBody.path, "string");
    assert.equal(largeBody.contents, "hello");

    for (let attempt = 0; attempt < 50; attempt += 1) {
      if (!existsSync(largeBody.path)) {
        break;
      }
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(existsSync(largeBody.path), false);

    const small = new FormData();
    small.append("note", "small file");
    small.append(
      "file",
      new Blob(["hi"], { type: "text/plain" }),
      "s.txt",
    );
    response = await fetch(`${base}/upload`, {
      method: "POST",
      body: small,
    });
    assert.equal(response.status, 200);
    const smallBody = await response.json();
    assert.equal(smallBody.spilled, false);
    assert.equal(smallBody.path, null);
    assert.equal(smallBody.contents, "hi");

    const missingNote = new FormData();
    missingNote.append(
      "file",
      new Blob(["x"], { type: "text/plain" }),
      "x.txt",
    );
    response = await fetch(`${base}/upload`, {
      method: "POST",
      body: missingNote,
    });
    assert.equal(response.status, 400);
    const validation = await response.json();
    assert.ok(
      validation.errors.some((issue) => issue.pointer === "#/body/note"),
    );
  });

  const limited = createServer({
    multipartLimits: { maxPartBytes: 3 },
  });
  limited.post("/upload", () => json({ ok: true }));
  await withServer(limited, async (base) => {
    const form = new FormData();
    form.append(
      "file",
      new Blob(["hello"], { type: "text/plain" }),
      "a.txt",
    );
    const response = await fetch(`${base}/upload`, {
      method: "POST",
      body: form,
    });
    assert.equal(response.status, 413);
  });
});

test("raw routes can stream request bodies when opted in", { timeout: 15_000 }, async () => {
  const server = createServer({ streamRequestBodies: true });
  server.raw(
    "POST",
    "/stream",
    async (ctx) => {
      assert.equal(ctx.body, undefined);
      assert.ok(ctx.bodyStream);
      const chunks = [];
      let total = 0;
      for await (const chunk of ctx.bodyStream) {
        chunks.push(chunk);
        total += chunk.length;
      }
      return json({
        total,
        bytesRead: ctx.bodyStream.bytesRead,
        text: Buffer.concat(chunks).toString("utf8"),
      });
    },
    { streamRequestBodies: true },
  );
  server.raw(
    "POST",
    "/next-chunk",
    async (ctx) => {
      let total = 0;
      let chunks = 0;
      for (;;) {
        const chunk = await ctx.bodyStream?.nextChunk();
        if (chunk === undefined) {
          break;
        }
        total += chunk.length;
        chunks += 1;
      }
      return json({ total, chunks });
    },
    { streamRequestBodies: true },
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/stream`, {
      method: "POST",
      headers: { "content-type": "text/plain" },
      body: "streamed request body",
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      total: 21,
      bytesRead: 21,
      text: "streamed request body",
    });

    response = await fetch(`${base}/next-chunk`, {
      method: "POST",
      body: "chunked",
    });
    assert.equal(response.status, 200);
    const body = await response.json();
    assert.equal(body.total, 7);
    assert.ok(body.chunks >= 1);
  });

  const buffered = createServer();
  buffered.raw(
    "POST",
    "/buffered",
    (ctx) =>
      json({
        hasStream: ctx.bodyStream !== undefined,
        body: ctx.body?.toString("utf8") ?? null,
      }),
    { streamRequestBodies: true },
  );
  await withServer(buffered, async (base) => {
    const response = await fetch(`${base}/buffered`, {
      method: "POST",
      body: "still buffered",
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      hasStream: false,
      body: "still buffered",
    });
  });

  const limited = createServer({
    streamRequestBodies: true,
    bodyLimitBytes: 4,
  });
  limited.raw(
    "POST",
    "/limited",
    async (ctx) => {
      await ctx.bodyStream.readToEnd();
      return json({ ok: true });
    },
    { streamRequestBodies: true },
  );
  await withServer(limited, async (base) => {
    const response = await fetch(`${base}/limited`, {
      method: "POST",
      body: "hello",
    });
    assert.equal(response.status, 413);
    assert.equal((await response.json()).title, "Payload Too Large");
  });
});

test("streaming responses send chunks and preserve status-handler headers", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.status(200, (ctx) =>
    withHeaders(ctx.response, { "x-stream-handler": "yes" }),
  );
  server.get("/stream", () =>
    stream(
      (async function* () {
        yield "hello ";
        yield Buffer.from("stream");
        yield new Uint8Array([33]);
      })(),
      { headers: { "content-type": "text/plain" } },
    ),
  );
  server.get("/empty-stream", () =>
    stream(
      (async function* () {
        // intentionally empty
      })(),
      { headers: { "content-type": "text/plain" } },
    ),
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/stream`);
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-stream-handler"), "yes");
    assert.equal(response.headers.get("content-type"), "text/plain");
    assert.equal(await response.text(), "hello stream!");

    response = await fetch(`${base}/stream`, { method: "HEAD" });
    assert.equal(response.status, 200);
    assert.equal(await response.text(), "");

    response = await fetch(`${base}/empty-stream`);
    assert.equal(response.status, 200);
    assert.equal(await response.text(), "");
  });
});

test("streaming responses work over prior-knowledge h2c", { timeout: 15_000 }, async () => {
  const server = createServer({ http2: true });
  server.get("/stream", () =>
    stream(
      (async function* () {
        yield "h2 ";
        yield "stream";
      })(),
      { headers: { "content-type": "text/plain" } },
    ),
  );
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const client = http2.connect(`http://127.0.0.1:${info.port}`);
  try {
    const response = await http2Request(client, { path: "/stream" });
    assert.equal(response.status, 200);
    assert.equal(response.body.toString("utf8"), "h2 stream");
  } finally {
    await closeHttp2Session(client);
    await server.close();
  }
});

test("SSE streams framed events with keep-alives", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/events", () =>
    sse(
      (async function* () {
        yield new SseEvent("hello\nworld", {
          event: "greeting",
          id: "1",
          retry: 2500,
        });
        yield "plain";
        yield { data: "separate", event: "two" };
      })(),
    ),
  );
  server.get("/idle", () =>
    sse(
      (async function* () {
        await new Promise((resolve) => setTimeout(resolve, 50));
        yield new SseEvent("done");
      })(),
      { keepAliveMs: 10 },
    ),
  );

  await withServer(server, async (base) => {
    const response = await fetch(`${base}/events`);
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "text/event-stream");
    assert.equal(response.headers.get("cache-control"), "no-cache");
    assert.equal(response.headers.get("x-accel-buffering"), "no");
    assert.equal(
      await response.text(),
      "event: greeting\nid: 1\nretry: 2500\ndata: hello\ndata: world\n\n" +
        "data: plain\n\n" +
        "event: two\ndata: separate\n\n",
    );

    const idle = await fetch(`${base}/idle`);
    const body = await idle.text();
    assert.ok(body.includes(":\n\n"));
    assert.ok(body.endsWith("data: done\n\n"));
  });
});

test("SSE replay logs assign ids and report evicted cursors", () => {
  const log = new SseEventLog(2);
  const first = log.push("a");
  const second = log.push({ data: "b", event: "b" });
  const third = log.push(new SseEvent("c", { id: "custom" }));
  assert.equal(first.id, "1");
  assert.equal(second.id, "2");
  assert.equal(third.id, "custom");
  assert.equal(log.length, 2);
  assert.deepEqual(
    log.since("2").map((event) => event.id),
    ["custom"],
  );
  assert.equal(log.since("custom").length, 0);
  assert.throws(() => log.since("1"), SseReplayError);
  assert.equal(lastEventId({ "last-event-id": " custom " }), "custom");
  assert.equal(lastEventId({ "last-event-id": ["custom", "old"] }), "custom");
  assert.equal(lastEventId({}), undefined);
});

test("routes enforce consumes, produces, Vary, and Accepted helpers", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.post("/submit", {
    consumes: "application/json",
    produces: ["application/json", "text/plain"],
    body: z.object({ name: z.string() }),
    handler: (ctx) => {
      if (ctx.accepted.bestOf(["application/json", "text/plain"]) === "text/plain") {
        return text(`plain ${ctx.body.name}`);
      }
      return json({ name: ctx.body.name, contentType: ctx.accepted.contentType });
    },
  });
  server.get("/fast", {
    produces: "application/json",
    handler: () => text("fast"),
  });
  server.group("/api", (group) => {
    group.raw(
      "POST",
      "/raw",
      (ctx) => json({ contentType: ctx.accepted.contentType }),
      { consumes: "application/json", produces: "application/json" },
    );
  });
  assert.throws(
    () =>
      server.get("/bad-media", {
        produces: "not-a-media-type",
        handler: () => text("bad"),
      }),
    /invalid produces media type/,
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/submit`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json;q=0.1, text/plain;q=0.9",
      },
      body: JSON.stringify({ name: "Ada" }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("vary"), "Accept");
    assert.equal(await response.text(), "plain Ada");

    response = await fetch(`${base}/submit`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "text/html",
      },
      body: JSON.stringify({ name: "Ada" }),
    });
    assert.equal(response.status, 406);
    assert.equal((await response.json()).title, "Not Acceptable");

    response = await fetch(`${base}/submit`, {
      method: "POST",
      headers: {
        "content-type": "text/plain",
        accept: "application/json",
      },
      body: "{\"name\":\"Ada\"}",
    });
    assert.equal(response.status, 415);
    assert.equal((await response.json()).title, "Unsupported Media Type");

    response = await fetch(`${base}/submit`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ name: "Ada" }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("vary"), "Accept");
    assert.equal(response.headers.get("content-type"), "application/json");
    assert.equal((await response.json()).contentType, "application/json");

    response = await fetch(`${base}/fast`, {
      headers: { accept: "text/html" },
    });
    assert.equal(response.status, 406);
    response = await fetch(`${base}/fast`, {
      headers: { accept: "application/json" },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("vary"), "Accept");

    response = await fetch(`${base}/api/raw`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "{}",
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("vary"), "Accept");
    assert.equal((await response.json()).contentType, "application/json");
  });
});

test("buffered responses compress eligible bodies with server preference", { timeout: 15_000 }, async () => {
  const server = createServer({
    compression: { minSize: 100, encodings: ["br", "gzip"] },
  });
  const large = "compress me ".repeat(200);
  server.get("/large", () => text(large));
  server.get("/small", () => text("tiny"));
  server.get("/binary", () =>
    raw(Buffer.alloc(2000, 7), { headers: { "content-type": "image/png" } }),
  );
  server.get("/stream", () =>
    stream(
      (async function* () {
        yield large;
      })(),
      { headers: { "content-type": "text/plain" } },
    ),
  );
  server.get("/preencoded", () =>
    text(large, { headers: { "content-encoding": "identity" } }),
  );
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  try {
    let response = await httpRequest({
      port: info.port,
      path: "/large",
      headers: { "accept-encoding": "gzip, br" },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers["content-encoding"], "br");
    assert.equal(response.headers.vary, "Accept-Encoding");
    assert.equal(
      response.headers["content-length"],
      String(response.body.length),
    );
    assert.equal(zlib.brotliDecompressSync(response.body).toString(), large);

    response = await httpRequest({
      port: info.port,
      path: "/large",
      headers: { "accept-encoding": "gzip" },
    });
    assert.equal(response.headers["content-encoding"], "gzip");
    assert.equal(response.headers.vary, "Accept-Encoding");
    assert.equal(zlib.gunzipSync(response.body).toString(), large);

    response = await httpRequest({
      port: info.port,
      path: "/large",
      headers: { "accept-encoding": "identity" },
    });
    assert.equal(response.headers["content-encoding"], undefined);
    assert.equal(response.headers.vary, "Accept-Encoding");
    assert.equal(response.body.toString(), large);

    response = await httpRequest({ port: info.port, path: "/large" });
    assert.equal(response.headers["content-encoding"], undefined);
    assert.equal(response.headers.vary, "Accept-Encoding");

    response = await httpRequest({
      port: info.port,
      path: "/small",
      headers: { "accept-encoding": "gzip" },
    });
    assert.equal(response.headers["content-encoding"], undefined);
    assert.equal(response.headers.vary, undefined);
    assert.equal(response.body.toString(), "tiny");

    response = await httpRequest({
      port: info.port,
      path: "/binary",
      headers: { "accept-encoding": "gzip" },
    });
    assert.equal(response.headers["content-encoding"], undefined);
    assert.equal(response.headers.vary, undefined);

    response = await httpRequest({
      port: info.port,
      path: "/stream",
      headers: { "accept-encoding": "gzip" },
    });
    assert.equal(response.headers["content-encoding"], undefined);
    assert.equal(response.headers.vary, undefined);
    assert.equal(response.body.toString(), large);

    response = await httpRequest({
      port: info.port,
      path: "/preencoded",
      headers: { "accept-encoding": "gzip" },
    });
    assert.equal(response.headers["content-encoding"], "identity");
    assert.equal(response.headers.vary, undefined);
    assert.equal(response.body.toString(), large);
  } finally {
    await server.close();
  }
});


test("streaming compression compresses eligible streams when enabled", { timeout: 15_000 }, async () => {
  const server = createServer({
    compression: { streaming: true, encodings: ["gzip"], minSize: 1024 },
  });
  const payload = "stream compress me ".repeat(200);
  const chunks = [payload.slice(0, 1000), payload.slice(1000)];
  server.get("/stream", () =>
    stream(
      (async function* () {
        for (const chunk of chunks) {
          yield chunk;
        }
      })(),
      {
        headers: { "content-type": "text/plain" },
        contentLength: Buffer.byteLength(payload),
      },
    ),
  );
  server.get("/sse", () =>
    stream(
      (async function* () {
        yield "data: hello\n\n";
      })(),
      { headers: { "content-type": "text/event-stream" } },
    ),
  );
  server.get("/event", () =>
    stream(
      (async function* () {
        yield "data: event\n\n";
      })(),
      { headers: { "content-type": "text/event-stream" } },
    ),
  );
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  try {
    let response = await httpRequest({
      port: info.port,
      path: "/stream",
      headers: { "accept-encoding": "gzip" },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers["content-encoding"], "gzip");
    assert.equal(response.headers.vary, "Accept-Encoding");
    assert.equal(response.headers["content-length"], undefined);
    assert.equal(zlib.gunzipSync(response.body).toString(), payload);

    response = await httpRequest({
      port: info.port,
      path: "/stream",
      headers: { "accept-encoding": "identity" },
    });
    assert.equal(response.headers["content-encoding"], undefined);
    assert.equal(response.headers.vary, "Accept-Encoding");
    assert.equal(
      response.headers["content-length"],
      String(Buffer.byteLength(payload)),
    );
    assert.equal(response.body.toString(), payload);

    response = await httpRequest({
      port: info.port,
      path: "/event",
      headers: { "accept-encoding": "gzip" },
    });
    assert.equal(response.headers["content-encoding"], undefined);
    assert.equal(response.headers.vary, undefined);
    assert.equal(response.body.toString(), "data: event\n\n");
  } finally {
    await server.close();
  }
});

test("encoded request bodies decode within bounds and expose semantic headers", { timeout: 15_000 }, async () => {
  const server = createServer({
    requestDecompression: { maxBodyBytes: 256 },
  });
  server.post("/echo", {
    body: z.object({ message: z.string() }),
    middleware: [
      async (ctx, next) => {
        const before = ctx.headers["content-encoding"] ?? "none";
        const decoded = ctx.hasBody ? await ctx.readBody() : undefined;
        const response = await next();
        const after = ctx.headers["content-encoding"] ?? "none";
        return withHeaders(response, {
          "x-encoding-before": before,
          "x-encoding-after": after,
          "x-middleware-body": decoded?.toString("utf8") ?? "",
        });
      },
    ],
    handler: (ctx) =>
      json({
        message: ctx.body.message,
        encoding: ctx.headers["content-encoding"] ?? null,
        contentLength: ctx.headers["content-length"] ?? null,
        contentType: ctx.headers["content-type"] ?? null,
      }),
  });
  server.raw("POST", "/raw", (ctx) =>
    json({
      text: ctx.body?.toString("utf8") ?? null,
      encoding: ctx.headers["content-encoding"] ?? null,
      contentLength: ctx.headers["content-length"] ?? null,
    }),
  );

  await withServer(server, async (base) => {
    const payload = Buffer.from(JSON.stringify({ message: "decoded" }));
    const gzipped = zlib.gzipSync(payload);
    let response = await fetch(`${base}/echo`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "content-encoding": "gzip",
      },
      body: gzipped,
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-encoding-before"), "none");
    assert.equal(response.headers.get("x-encoding-after"), "none");
    assert.equal(
      response.headers.get("x-middleware-body"),
      payload.toString("utf8"),
    );
    assert.deepEqual(await response.json(), {
      message: "decoded",
      encoding: null,
      contentLength: null,
      contentType: "application/json",
    });

    const deflated = zlib.deflateSync(payload);
    response = await fetch(`${base}/raw`, {
      method: "POST",
      headers: { "content-encoding": "deflate" },
      body: deflated,
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      text: payload.toString("utf8"),
      encoding: null,
      contentLength: null,
    });

    response = await fetch(`${base}/echo`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "content-encoding": "gzip",
      },
      body: Buffer.from("not gzip"),
    });
    assert.equal(response.status, 400);
    assert.equal(
      (await response.json()).detail,
      "request body is not valid for its Content-Encoding",
    );

    const oversized = zlib.gzipSync(Buffer.alloc(1000, 65));
    response = await fetch(`${base}/echo`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "content-encoding": "gzip",
      },
      body: oversized,
    });
    assert.equal(response.status, 413);
    assert.equal(
      (await response.json()).detail,
      "decoded request body exceeds the configured limit",
    );

    response = await fetch(`${base}/echo`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "content-encoding": "compress",
      },
      body: gzipped,
    });
    assert.equal(response.status, 415);
    assert.equal(
      (await response.json()).detail,
      "unsupported request Content-Encoding",
    );

    response = await fetch(`${base}/echo`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "content-encoding": "gzip, deflate",
      },
      body: gzipped,
    });
    assert.equal(response.status, 415);
    assert.equal(
      (await response.json()).detail,
      "stacked request Content-Encoding values are not supported",
    );
  });
});

test("buffered compression works over prior-knowledge h2c", { timeout: 15_000 }, async () => {
  const server = createServer({
    http2: true,
    compression: { minSize: 1, encodings: ["gzip"] },
  });
  const large = "h2 compression ".repeat(100);
  server.get("/large", () => text(large));
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const client = http2.connect(`http://127.0.0.1:${info.port}`);
  try {
    const response = await http2Request(client, {
      path: "/large",
      headers: { "accept-encoding": "gzip" },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers["content-encoding"], "gzip");
    assert.equal(
      zlib.gunzipSync(response.body).toString("utf8"),
      large,
    );
  } finally {
    await closeHttp2Session(client);
    await server.close();
  }
});

test("CORS handles preflights and actual responses with origin policies", { timeout: 15_000 }, async () => {
  const server = createServer({
    cors: {
      origins: ["https://app.example"],
      methods: ["GET", "POST"],
      allowedHeaders: ["x-token"],
      exposedHeaders: ["x-request-id"],
      allowCredentials: true,
      maxAgeSeconds: 600,
    },
  });
  server.use(async (_ctx, next) =>
    withHeaders(await next(), { "x-middleware": "yes" }),
  );
  server.get("/data", () =>
    json({ ok: true }, { headers: { "x-request-id": "req-1" } }),
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/data`, {
      method: "OPTIONS",
      headers: {
        origin: "https://app.example",
        "access-control-request-method": "POST",
        "access-control-request-headers": "X-Token",
      },
    });
    assert.equal(response.status, 204);
    assert.equal(response.headers.get("x-middleware"), "yes");
    assert.equal(
      response.headers.get("vary"),
      "Origin, Access-Control-Request-Method, Access-Control-Request-Headers",
    );
    assert.equal(
      response.headers.get("access-control-allow-origin"),
      "https://app.example",
    );
    assert.equal(
      response.headers.get("access-control-allow-credentials"),
      "true",
    );
    assert.equal(
      response.headers.get("access-control-allow-methods"),
      "GET, POST",
    );
    assert.equal(
      response.headers.get("access-control-allow-headers"),
      "x-token",
    );
    assert.equal(response.headers.get("access-control-max-age"), "600");

    response = await fetch(`${base}/data`, {
      headers: { origin: "https://app.example" },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-middleware"), "yes");
    assert.equal(
      response.headers.get("access-control-allow-origin"),
      "https://app.example",
    );
    assert.equal(
      response.headers.get("access-control-allow-credentials"),
      "true",
    );
    assert.equal(
      response.headers.get("access-control-expose-headers"),
      "x-request-id",
    );
    assert.equal(response.headers.get("vary"), "Origin");

    response = await fetch(`${base}/data`, {
      method: "OPTIONS",
      headers: {
        origin: "https://evil.example",
        "access-control-request-method": "POST",
      },
    });
    assert.equal(response.status, 204);
    assert.equal(
      response.headers.get("vary"),
      "Origin, Access-Control-Request-Method, Access-Control-Request-Headers",
    );
    assert.equal(response.headers.get("access-control-allow-origin"), null);

    response = await fetch(`${base}/data`, {
      method: "OPTIONS",
      headers: {
        origin: "https://app.example",
        "access-control-request-method": "DELETE",
      },
    });
    assert.equal(response.status, 204);
    assert.equal(response.headers.get("access-control-allow-origin"), null);

    response = await fetch(`${base}/data`, {
      method: "OPTIONS",
      headers: {
        origin: "https://app.example",
        "access-control-request-method": "POST",
        "access-control-request-headers": "x-other",
      },
    });
    assert.equal(response.status, 204);
    assert.equal(response.headers.get("access-control-allow-origin"), null);

    response = await fetch(`${base}/data`, {
      headers: { origin: "https://evil.example" },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("access-control-allow-origin"), null);
  });

  const permissive = createServer({ cors: { origins: "*" } });
  permissive.get("/data", () => json({ ok: true }));
  await withServer(permissive, async (base) => {
    let response = await fetch(`${base}/data`, {
      method: "OPTIONS",
      headers: {
        origin: "https://any.example",
        "access-control-request-method": "POST",
        "access-control-request-headers": "X-One, X-Two",
      },
    });
    assert.equal(response.status, 204);
    assert.equal(response.headers.get("access-control-allow-origin"), "*");
    assert.equal(
      response.headers.get("access-control-allow-headers"),
      "X-One, X-Two",
    );
    assert.equal(response.headers.get("access-control-allow-methods"), "GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS");

    response = await fetch(`${base}/data`, {
      headers: { origin: "https://any.example" },
    });
    assert.equal(response.headers.get("access-control-allow-origin"), "*");
    assert.equal(response.headers.get("vary"), null);
  });

  const credentialed = createServer({
    cors: { origins: "*", allowCredentials: true },
  });
  credentialed.get("/data", () => json({ ok: true }));
  await withServer(credentialed, async (base) => {
    for (const origin of ["https://any.example", "null"]) {
      let response = await fetch(`${base}/data`, {
        method: "OPTIONS",
        headers: {
          origin,
          "access-control-request-method": "GET",
        },
      });
      assert.equal(response.status, 204);
      assert.equal(
        response.headers.get("vary"),
        "Origin, Access-Control-Request-Method, Access-Control-Request-Headers",
      );
      assert.equal(response.headers.get("access-control-allow-origin"), null);
      assert.equal(
        response.headers.get("access-control-allow-credentials"),
        null,
      );
      assert.equal(response.headers.get("access-control-allow-methods"), null);

      response = await fetch(`${base}/data`, { headers: { origin } });
      assert.equal(response.status, 200);
      assert.equal(response.headers.get("access-control-allow-origin"), null);
      assert.equal(
        response.headers.get("access-control-allow-credentials"),
        null,
      );
    }
  });
});

test("CORS credentials require an exact non-null origin allowlist", { timeout: 15_000 }, async () => {
  const credentialed = createServer({
    cors: {
      origins: ["https://app.example", "null"],
      allowCredentials: true,
    },
  });
  credentialed.get("/data", () => json({ ok: true }));
  await withServer(credentialed, async (base) => {
    let response = await fetch(`${base}/data`, {
      method: "OPTIONS",
      headers: {
        origin: "https://app.example",
        "access-control-request-method": "GET",
      },
    });
    assert.equal(response.status, 204);
    assert.equal(
      response.headers.get("access-control-allow-origin"),
      "https://app.example",
    );
    assert.equal(
      response.headers.get("access-control-allow-credentials"),
      "true",
    );

    response = await fetch(`${base}/data`, {
      headers: { origin: "https://app.example" },
    });
    assert.equal(response.status, 200);
    assert.equal(
      response.headers.get("access-control-allow-origin"),
      "https://app.example",
    );
    assert.equal(
      response.headers.get("access-control-allow-credentials"),
      "true",
    );
    assert.equal(response.headers.get("vary"), "Origin");

    for (const origin of ["https://evil.example", "null"]) {
      response = await fetch(`${base}/data`, {
        method: "OPTIONS",
        headers: {
          origin,
          "access-control-request-method": "GET",
        },
      });
      assert.equal(response.status, 204);
      assert.equal(response.headers.get("access-control-allow-origin"), null);
      assert.equal(
        response.headers.get("access-control-allow-credentials"),
        null,
      );

      response = await fetch(`${base}/data`, { headers: { origin } });
      assert.equal(response.status, 200);
      assert.equal(response.headers.get("access-control-allow-origin"), null);
      assert.equal(
        response.headers.get("access-control-allow-credentials"),
        null,
      );
    }
  });

  const wildcardWithoutCredentials = createServer({ cors: { origins: "*" } });
  wildcardWithoutCredentials.get("/data", () => json({ ok: true }));
  await withServer(wildcardWithoutCredentials, async (base) => {
    let response = await fetch(`${base}/data`, {
      method: "OPTIONS",
      headers: { origin: "null", "access-control-request-method": "GET" },
    });
    assert.equal(response.status, 204);
    assert.equal(response.headers.get("access-control-allow-origin"), "*");
    assert.equal(
      response.headers.get("access-control-allow-credentials"),
      null,
    );

    response = await fetch(`${base}/data`, { headers: { origin: "null" } });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("access-control-allow-origin"), "*");
  });

  const exactWithoutCredentials = createServer({
    cors: { origins: ["https://app.example"] },
  });
  exactWithoutCredentials.get("/data", () => json({ ok: true }));
  await withServer(exactWithoutCredentials, async (base) => {
    let response = await fetch(`${base}/data`, {
      headers: { origin: "https://app.example" },
    });
    assert.equal(response.status, 200);
    assert.equal(
      response.headers.get("access-control-allow-origin"),
      "https://app.example",
    );

    for (const origin of ["https://evil.example", "null"]) {
      response = await fetch(`${base}/data`, { headers: { origin } });
      assert.equal(response.status, 200);
      assert.equal(response.headers.get("access-control-allow-origin"), null);
    }
  });
});

test("security headers apply defaults, HTTPS HSTS, and custom policies", { timeout: 15_000 }, async () => {
  const server = createServer({ securityHeaders: true });
  server.get("/ok", () => text("ok"));
  await withServer(server, async (base) => {
    let response = await fetch(`${base}/ok`);
    assert.equal(response.status, 200);
    assert.equal(
      response.headers.get("content-security-policy"),
      "default-src 'none'; frame-ancestors 'none'; base-uri 'self'",
    );
    assert.equal(response.headers.get("x-content-type-options"), "nosniff");
    assert.equal(response.headers.get("x-frame-options"), "DENY");
    assert.equal(response.headers.get("referrer-policy"), "no-referrer");
    assert.equal(
      response.headers.get("permissions-policy"),
      "camera=(), microphone=(), geolocation=()",
    );
    assert.equal(
      response.headers.get("cross-origin-opener-policy"),
      "same-origin",
    );
    assert.equal(response.headers.get("strict-transport-security"), null);

    response = await fetch(`${base}/missing`);
    assert.equal(response.status, 404);
    assert.equal(response.headers.get("x-content-type-options"), "nosniff");
  });

  const secure = createServer({
    https: TLS_OPTIONS,
    securityHeaders: true,
  });
  secure.get("/ok", () => text("ok"));
  const info = await secure.listen({ host: "127.0.0.1", port: 0 });
  try {
    const response = await httpsRequest({ port: info.port, path: "/ok" });
    assert.equal(response.status, 200);
    assert.equal(
      response.headers["strict-transport-security"],
      "max-age=31536000; includeSubDomains",
    );
  } finally {
    await secure.close();
  }

  const custom = createServer({
    securityHeaders: {
      contentSecurityPolicy: "default-src 'self'",
      strictTransportSecurity: false,
      frameOptions: "SAMEORIGIN",
      referrerPolicy: "no-referrer-when-downgrade",
      permissionsPolicy: "camera=()",
      crossOriginOpenerPolicy: "same-origin-allow-popups",
      headers: { "x-extra": "yes" },
    },
  });
  custom.get("/ok", () => text("ok"));
  await withServer(custom, async (base) => {
    const response = await fetch(`${base}/ok`);
    assert.equal(
      response.headers.get("content-security-policy"),
      "default-src 'self'",
    );
    assert.equal(response.headers.get("x-frame-options"), "SAMEORIGIN");
    assert.equal(
      response.headers.get("referrer-policy"),
      "no-referrer-when-downgrade",
    );
    assert.equal(response.headers.get("permissions-policy"), "camera=()");
    assert.equal(
      response.headers.get("cross-origin-opener-policy"),
      "same-origin-allow-popups",
    );
    assert.equal(response.headers.get("x-extra"), "yes");
    assert.equal(response.headers.get("strict-transport-security"), null);
  });
});

test("trusted proxies resolve Forwarded and X-Forwarded metadata", { timeout: 15_000 }, async () => {
  const server = createServer({
    trustedProxies: { loopback: true },
  });
  server.get("/who", (ctx) =>
    json({
      clientIp: ctx.clientIp ?? null,
      peerIp: ctx.peerIp ?? null,
      scheme: ctx.scheme,
    }),
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/who`);
    assert.equal(response.status, 200);
    const baseline = await response.json();
    assert.equal(baseline.scheme, "http");
    assert.equal(baseline.clientIp, baseline.peerIp);

    response = await fetch(`${base}/who`, {
      headers: { forwarded: "for=203.0.113.9;proto=https" },
    });
    assert.deepEqual(await response.json(), {
      clientIp: "203.0.113.9",
      peerIp: baseline.peerIp,
      scheme: "https",
    });

    response = await fetch(`${base}/who`, {
      headers: {
        forwarded: "for=198.51.100.2, for=127.0.0.1;proto=https",
      },
    });
    let body = await response.json();
    assert.equal(body.clientIp, "198.51.100.2");
    assert.equal(body.scheme, "https");

    response = await fetch(`${base}/who`, {
      headers: {
        forwarded: 'for="[2001:db8::1]:4711";proto=https',
      },
    });
    body = await response.json();
    assert.equal(body.clientIp, "2001:db8::1");
    assert.equal(body.scheme, "https");

    response = await fetch(`${base}/who`, {
      headers: {
        forwarded: "garbage",
        "x-forwarded-for": "203.0.113.5",
        "x-forwarded-proto": "https",
      },
    });
    body = await response.json();
    assert.equal(body.clientIp, baseline.peerIp);
    assert.equal(body.scheme, "http");

    response = await fetch(`${base}/who`, {
      headers: {
        "x-forwarded-for": "198.51.100.1, 127.0.0.1",
        "x-forwarded-proto": "https",
      },
    });
    body = await response.json();
    assert.equal(body.clientIp, "198.51.100.1");
    assert.equal(body.scheme, "https");

    response = await fetch(`${base}/who`, {
      headers: {
        "x-forwarded-for": "bogus",
        "x-forwarded-proto": "https",
      },
    });
    body = await response.json();
    assert.equal(body.clientIp, baseline.peerIp);
    assert.equal(body.scheme, "https");
  });

  const untrusted = createServer({
    trustedProxies: { addresses: ["192.0.2.1"] },
  });
  untrusted.get("/who", (ctx) =>
    json({ clientIp: ctx.clientIp ?? null, peerIp: ctx.peerIp ?? null }),
  );
  await withServer(untrusted, async (base) => {
    const response = await fetch(`${base}/who`, {
      headers: { "x-forwarded-for": "203.0.113.5" },
    });
    const body = await response.json();
    assert.equal(body.clientIp, body.peerIp);
  });

  const cidr = createServer({
    trustedProxies: { cidrs: ["127.0.0.0/8"] },
  });
  cidr.get("/who", (ctx) => json({ clientIp: ctx.clientIp ?? null }));
  await withServer(cidr, async (base) => {
    const response = await fetch(`${base}/who`, {
      headers: { "x-forwarded-for": "203.0.113.5" },
    });
    assert.equal((await response.json()).clientIp, "203.0.113.5");
  });

  const forwardedHsts = createServer({
    trustedProxies: { loopback: true },
    securityHeaders: true,
  });
  forwardedHsts.get("/secure", () => text("secure"));
  await withServer(forwardedHsts, async (base) => {
    const response = await fetch(`${base}/secure`, {
      headers: { "x-forwarded-proto": "https", "x-forwarded-for": "203.0.113.5" },
    });
    assert.equal(
      response.headers.get("strict-transport-security"),
      "max-age=31536000; includeSubDomains",
    );
  });
});

test("static files serve validators, ranges, precompressed variants, and path safety", { timeout: 20_000 }, async () => {
  const fixture = staticFixture();
  const server = createServer({ securityHeaders: true });
  server.serveStatic("/assets", {
    root: fixture.root,
    cacheControl: "public, max-age=60",
  });
  try {
    await withServer(server, async (_base, info) => {
      const original = Buffer.from("hello static");
      let response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
      });
      assert.equal(response.status, 200);
      assert.equal(response.headers["content-type"], "text/plain");
      assert.equal(response.headers["cache-control"], "public, max-age=60");
      assert.equal(response.headers["accept-ranges"], "bytes");
      assert.equal(response.headers["x-content-type-options"], "nosniff");
      assert.equal(response.headers.vary, "Accept-Encoding");
      assert.equal(response.headers["content-length"], String(original.length));
      assert.equal(response.body.length, original.length);
      assert.equal(response.body.toString(), "hello static");
      assert.equal(
        response.headers["content-security-policy"],
        "default-src 'none'; frame-ancestors 'none'; base-uri 'self'",
      );
      const etag = response.headers.etag;
      const lastModified = response.headers["last-modified"];
      assert.match(etag, /^"[0-9a-f]+-[0-9a-f]+"$/);
      assert.ok(!Number.isNaN(Date.parse(lastModified)));

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        method: "HEAD",
      });
      assert.equal(response.status, 200);
      assert.equal(response.body.length, 0);
      assert.equal(response.headers["content-length"], String(original.length));

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { "if-none-match": etag },
      });
      assert.equal(response.status, 304);
      assert.equal(response.body.length, 0);
      assert.equal(response.headers.etag, etag);
      assert.equal(response.headers.vary, "Accept-Encoding");

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { "if-none-match": `W/${etag}` },
      });
      assert.equal(response.status, 304);

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { "if-modified-since": lastModified },
      });
      assert.equal(response.status, 304);

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { range: "bytes=0-4" },
      });
      assert.equal(response.status, 206);
      assert.equal(response.body.toString(), "hello");
      assert.equal(response.headers["content-range"], "bytes 0-4/12");
      assert.equal(response.headers["content-length"], "5");

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { range: "bytes=-6" },
      });
      assert.equal(response.status, 206);
      assert.equal(response.body.toString(), "static");

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { range: "bytes=abc" },
      });
      assert.equal(response.status, 200);
      assert.equal(response.body.toString(), "hello static");

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { range: "bytes=100-200" },
      });
      assert.equal(response.status, 416);
      assert.equal(response.headers["content-range"], "bytes */12");
      assert.equal(response.body.length, 0);

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { range: "bytes=0-1,6-7" },
      });
      assert.equal(response.status, 206);
      const multipartType = response.headers["content-type"];
      assert.ok(multipartType.startsWith("multipart/byteranges; boundary="));
      const boundary = multipartType.slice(
        "multipart/byteranges; boundary=".length,
      );
      assert.equal(
        response.headers["content-length"],
        String(response.body.length),
      );
      const multipart = response.body.toString("utf8");
      assert.ok(
        multipart.includes(
          `--${boundary}\r\nContent-Type: text/plain\r\nContent-Range: bytes 0-1/12\r\n\r\nhe\r\n`,
        ),
      );
      assert.ok(
        multipart.includes(
          `--${boundary}\r\nContent-Type: text/plain\r\nContent-Range: bytes 6-7/12\r\n\r\nst\r\n`,
        ),
      );
      assert.ok(multipart.endsWith(`--${boundary}--\r\n`));

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { range: "bytes=0-4", "if-range": etag },
      });
      assert.equal(response.status, 206);
      assert.equal(response.body.toString(), "hello");
      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { range: "bytes=0-4", "if-range": `W/${etag}` },
      });
      assert.equal(response.status, 200);
      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { range: "bytes=0-4", "if-range": lastModified },
      });
      assert.equal(response.status, 206);
      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { range: "bytes=0-4", "if-range": '"mismatch"' },
      });
      assert.equal(response.status, 200);

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { "accept-encoding": "br" },
      });
      assert.equal(response.status, 200);
      assert.equal(response.headers["content-encoding"], "br");
      assert.equal(response.headers.vary, "Accept-Encoding");
      assert.equal(
        zlib.brotliDecompressSync(response.body).toString("utf8"),
        "hello static",
      );

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { "accept-encoding": "gzip" },
      });
      assert.equal(response.headers["content-encoding"], "gzip");
      assert.equal(
        zlib.gunzipSync(response.body).toString("utf8"),
        "hello static",
      );

      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        headers: { "accept-encoding": "identity" },
      });
      assert.equal(response.headers["content-encoding"], undefined);
      assert.equal(response.body.toString(), "hello static");
      assert.equal(response.headers.vary, "Accept-Encoding");

      response = await httpRequest({
        port: info.port,
        path: "/assets/%2e%2e/escape.txt",
      });
      assert.equal(response.status, 400);
      response = await httpRequest({
        port: info.port,
        path: "/assets/escape.txt",
      });
      assert.equal(response.status, 404);
      response = await httpRequest({
        port: info.port,
        path: "/assets/missing.txt",
      });
      assert.equal(response.status, 404);
      response = await httpRequest({
        port: info.port,
        path: "/assets/hello.txt",
        method: "POST",
      });
      assert.equal(response.status, 405);
    });
  } finally {
    fixture.cleanup();
  }
});

test("static indexes, SPA fallback, listings, root mounts, and groups work", { timeout: 20_000 }, async () => {
  const fixture = staticFixture();
  try {
    const server = createServer();
    server.serveStatic("/assets", {
      root: fixture.root,
      directoryListing: true,
    });
    server.serveStatic("/app", {
      root: fixture.root,
      spaFallback: true,
    });
    server.serveStatic("/", { root: fixture.root });
    server.get("/api/ping", () => json({ ok: true }));
    server.group("/v1", (group) => {
      group.serveStatic("/static", { root: fixture.root });
    });

    await withServer(server, async (_base, info) => {
      const request = (requestPath, method = "GET") =>
        httpRequest({ port: info.port, path: requestPath, method });

      let response = await request("/assets");
      assert.equal(response.status, 200);
      assert.equal(response.body.toString(), "<h1>root index</h1>");

      response = await request("/assets/withindex");
      assert.equal(response.status, 200);
      assert.equal(response.body.toString(), "<h1>with index</h1>");

      response = await request("/assets/withindex/");
      assert.equal(response.status, 200);
      assert.equal(response.body.toString(), "<h1>with index</h1>");

      response = await request("/assets/listdir");
      assert.equal(response.status, 308);
      assert.equal(
        response.headers.location,
        "/assets/listdir/",
      );

      response = await request("/assets/listdir?x=1");
      assert.equal(response.status, 308);
      assert.equal(
        response.headers.location,
        "/assets/listdir/?x=1",
      );

      response = await request("/assets/listdir/");
      assert.equal(response.status, 200);
      assert.equal(
        response.headers["content-type"],
        "text/html; charset=utf-8",
      );
      assert.equal(response.headers["x-content-type-options"], "nosniff");
      assert.equal(
        response.headers["cache-control"],
        "public, max-age=0, must-revalidate",
      );
      assert.equal(
        response.headers["content-length"],
        String(response.body.length),
      );
      const listing = response.body.toString("utf8");
      assert.ok(listing.includes("Index of /listdir/"));
      assert.ok(listing.includes('<a href="../">../</a>'));
      assert.ok(listing.includes('href="a%20b.txt">a b.txt</a>'));
      assert.ok(listing.includes('href="%3Cx%3E.txt">&lt;x&gt;.txt</a>'));
      assert.ok(listing.includes('href="sub/">sub/</a>'));

      response = await request("/assets/listdir/", "HEAD");
      assert.equal(response.status, 200);
      assert.equal(response.body.length, 0);
      assert.equal(
        response.headers["content-length"],
        String(Buffer.byteLength(listing)),
      );

      response = await request("/app/missing/path");
      assert.equal(response.status, 200);
      assert.equal(response.headers["content-type"], "text/html");
      assert.equal(response.body.toString(), "<h1>root index</h1>");

      response = await request("/app/hello.txt");
      assert.equal(response.status, 200);
      assert.equal(response.body.toString(), "hello static");

      response = await request("/api/ping");
      assert.equal(response.status, 200);
      assert.equal(response.headers["content-type"], "application/json");
      assert.deepEqual(JSON.parse(response.body.toString()), { ok: true });

      response = await request("/hello.txt");
      assert.equal(response.status, 200);
      assert.equal(response.body.toString(), "hello static");

      response = await request("/v1/static/hello.txt");
      assert.equal(response.status, 200);
      assert.equal(response.body.toString(), "hello static");
    });
  } finally {
    fixture.cleanup();
  }
});

test("cookie jars support signed, private, rotating, and removable cookies", { timeout: 20_000 }, async () => {
  const currentKey = Buffer.alloc(64, 7);
  const previousKey = Buffer.alloc(64, 9);
  const server = createServer({
    cookies: {
      signingKey: currentKey,
      privateKey: currentKey,
      previousPrivateKeys: [previousKey],
    },
  });
  server.get("/plain/set", (ctx) => {
    ctx.cookieJar.add("plain", "hello", {
      path: "/",
      httpOnly: true,
      secure: true,
      sameSite: "lax",
      maxAge: 60,
    });
    return text("ok");
  });
  server.get("/plain/get", (ctx) =>
    json({
      value: ctx.cookieJar.get("plain") ?? null,
      raw: ctx.cookies.plain ?? null,
    }),
  );
  server.get("/plain/clear", (ctx) => {
    ctx.cookieJar.remove("plain", { path: "/" });
    return text("cleared");
  });
  server.get("/signed/set", (ctx) => {
    ctx.cookieJar.addSigned("signed", "hello", {
      path: "/",
      httpOnly: true,
    });
    return text("ok");
  });
  server.get("/signed/get", (ctx) =>
    json({
      value: ctx.cookieJar.getSigned("signed") ?? null,
      raw: ctx.cookieJar.get("signed") ?? null,
    }),
  );
  server.get("/private/set", (ctx) => {
    ctx.cookieJar.addPrivate("secret", "top secret", {
      path: "/",
      httpOnly: true,
    });
    return text("ok");
  });
  server.get("/private/get", (ctx) =>
    json({
      value: ctx.cookieJar.getPrivate("secret") ?? null,
    }),
  );

  await withServer(server, async (_base, info) => {
    const request = (requestPath, headers = {}) =>
      httpRequest({
        port: info.port,
        path: requestPath,
        headers,
      });

    let response = await request("/plain/set");
    let setCookie = response.headers["set-cookie"];
    assert.ok(Array.isArray(setCookie));
    assert.equal(
      setCookie[0],
      "plain=hello; Max-Age=60; Path=/; HttpOnly; Secure; SameSite=Lax",
    );

    response = await request("/plain/get", {
      cookie: "plain=hello",
    });
    assert.deepEqual(JSON.parse(response.body.toString()), {
      value: "hello",
      raw: "hello",
    });

    response = await request("/plain/clear");
    setCookie = response.headers["set-cookie"];
    assert.ok(
      setCookie[0].startsWith(
        "plain=; Max-Age=0; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
      ),
    );

    response = await request("/signed/set");
    setCookie = response.headers["set-cookie"];
    const signedValue = cookieHeaderValue(setCookie[0]);
    assert.equal(
      signedValue,
      `${createHmac("sha256", currentKey.subarray(0, 32))
        .update("hello")
        .digest("base64")}hello`,
    );
    assert.ok(setCookie[0].includes("Path=/"));
    assert.ok(setCookie[0].includes("HttpOnly"));

    response = await request("/signed/get", {
      cookie: `signed=${signedValue}`,
    });
    assert.deepEqual(JSON.parse(response.body.toString()), {
      value: "hello",
      raw: signedValue,
    });

    response = await request("/signed/get", {
      cookie: `signed=${signedValue.slice(0, -1)}x`,
    });
    assert.equal(
      JSON.parse(response.body.toString()).value,
      null,
    );

    response = await request("/private/set");
    setCookie = response.headers["set-cookie"];
    const privateValue = cookieHeaderValue(setCookie[0]);
    assert.ok(!setCookie[0].includes("top secret"));
    assert.equal(
      decryptPrivateCookie(
        currentKey.subarray(32, 64),
        "secret",
        privateValue,
      ),
      "top secret",
    );

    response = await request("/private/get", {
      cookie: `secret=${privateValue}`,
    });
    assert.deepEqual(JSON.parse(response.body.toString()), {
      value: "top secret",
    });

    const rotatedValue = encryptPrivateCookie(
      previousKey.subarray(32, 64),
      "secret",
      "top secret",
    );
    response = await request("/private/get", {
      cookie: `secret=${rotatedValue}`,
    });
    assert.deepEqual(JSON.parse(response.body.toString()), {
      value: "top secret",
    });
    const reissued = response.headers["set-cookie"];
    assert.ok(Array.isArray(reissued));
    const newPrivateValue = cookieHeaderValue(reissued[0]);
    assert.notEqual(newPrivateValue, rotatedValue);
    assert.equal(
      decryptPrivateCookie(
        currentKey.subarray(32, 64),
        "secret",
        newPrivateValue,
      ),
      "top secret",
    );
  });
});

test("sessions load lazily, persist, slide, rotate keys, expire, and destroy", { timeout: 20_000 }, async () => {
  const currentKey = Buffer.alloc(64, 11);
  const previousKey = Buffer.alloc(64, 12);
  const store = new MemorySessionStore();

  const server = createServer({
    sessions: {
      key: currentKey,
      store,
      ttlMs: 60_000,
      secure: false,
    },
  });
  server.get("/session/set", (ctx) => {
    ctx.session.set("user", { name: "Ada", visits: 1 });
    return json({ id: ctx.session.id });
  });
  server.get("/session/read", (ctx) =>
    json({
      id: ctx.session.id,
      user: ctx.session.get("user") ?? null,
    }),
  );
  server.get("/session/destroy", (ctx) => {
    ctx.session.destroy();
    return text("destroyed");
  });

  await withServer(server, async (_base, info) => {
    const request = (requestPath, headers = {}) =>
      httpRequest({ port: info.port, path: requestPath, headers });

    let response = await request("/session/read");
    assert.equal(response.headers["set-cookie"], undefined);
    let body = JSON.parse(response.body.toString());
    assert.equal(body.user, null);
    const firstAnonymousId = body.id;

    response = await request("/session/set");
    let setCookie = response.headers["set-cookie"];
    assert.ok(Array.isArray(setCookie));
    const saved = JSON.parse(response.body.toString());
    assert.notEqual(saved.id, firstAnonymousId);
    const signedValue = cookieHeaderValue(setCookie[0]);
    assert.equal(
      signedValue,
      `${createHmac("sha256", currentKey.subarray(0, 32))
        .update(saved.id)
        .digest("base64")}${saved.id}`,
    );
    assert.equal(
      setCookie[0],
      `session=${signedValue}; Max-Age=60; Path=/; HttpOnly; SameSite=Lax`,
    );

    response = await request("/session/read", {
      cookie: `session=${signedValue}`,
    });
    assert.equal(response.headers["set-cookie"], undefined);
    assert.deepEqual(JSON.parse(response.body.toString()), {
      id: saved.id,
      user: { name: "Ada", visits: 1 },
    });

    const oldServer = createServer({
      sessions: {
        key: previousKey,
        store,
        ttlMs: 60_000,
        secure: false,
      },
    });
    oldServer.get("/session/set", (ctx) => {
      ctx.session.set("user", { name: "Old", visits: 2 });
      return json({ id: ctx.session.id });
    });
    await withServer(oldServer, async (_base, oldInfo) => {
      const oldResponse = await httpRequest({
        port: oldInfo.port,
        path: "/session/set",
      });
      const oldCookie = oldResponse.headers["set-cookie"][0];
      const oldValue = cookieHeaderValue(oldCookie);
      const rotatedServer = createServer({
        sessions: {
          key: currentKey,
          previousKeys: [previousKey],
          store,
          ttlMs: 60_000,
          secure: false,
        },
      });
      rotatedServer.get("/session/read", (ctx) =>
        json({ id: ctx.session.id, user: ctx.session.get("user") ?? null }),
      );
      await withServer(rotatedServer, async (_base, rotatedInfo) => {
        const rotatedResponse = await httpRequest({
          port: rotatedInfo.port,
          path: "/session/read",
          headers: { cookie: `session=${oldValue}` },
        });
        const rotatedBody = JSON.parse(rotatedResponse.body.toString());
        assert.equal(rotatedBody.user.name, "Old");
        const rotatedCookie = rotatedResponse.headers["set-cookie"];
        assert.ok(Array.isArray(rotatedCookie));
        assert.equal(
          cookieHeaderValue(rotatedCookie[0]),
          `${createHmac("sha256", currentKey.subarray(0, 32))
            .update(rotatedBody.id)
            .digest("base64")}${rotatedBody.id}`,
        );
      });
    });

    const sliding = createServer({
      sessions: {
        key: currentKey,
        store,
        ttlMs: 60_000,
        sliding: true,
        secure: false,
      },
    });
    sliding.get("/session/read", (ctx) =>
      json({ id: ctx.session.id, user: ctx.session.get("user") ?? null }),
    );
    await withServer(sliding, async (_base, slidingInfo) => {
      const response = await httpRequest({
        port: slidingInfo.port,
        path: "/session/read",
        headers: { cookie: `session=${signedValue}` },
      });
      assert.ok(Array.isArray(response.headers["set-cookie"]));
      assert.equal(
        cookieHeaderValue(response.headers["set-cookie"][0]),
        signedValue,
      );
    });

    response = await request("/session/destroy", {
      cookie: `session=${signedValue}`,
    });
    setCookie = response.headers["set-cookie"];
    assert.ok(Array.isArray(setCookie));
    assert.equal(
      setCookie[0],
      "session=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax",
    );
    response = await request("/session/read", {
      cookie: `session=${signedValue}`,
    });
    body = JSON.parse(response.body.toString());
    assert.equal(body.user, null);
    assert.equal(response.headers["set-cookie"], undefined);
  });

  const shortLived = createServer({
    sessions: {
      key: currentKey,
      ttlMs: 50,
      secure: false,
    },
  });
  shortLived.get("/set", (ctx) => {
    ctx.session.set("value", "temporary");
    return json({ id: ctx.session.id });
  });
  shortLived.get("/read", (ctx) =>
    json({ value: ctx.session.get("value") ?? null }),
  );
  await withServer(shortLived, async (_base, info) => {
    const setResponse = await httpRequest({
      port: info.port,
      path: "/set",
    });
    const cookie = setResponse.headers["set-cookie"][0];
    await new Promise((resolve) => setTimeout(resolve, 80));
    const response = await httpRequest({
      port: info.port,
      path: "/read",
      headers: { cookie },
    });
    assert.equal(JSON.parse(response.body.toString()).value, null);
    assert.equal(response.headers["set-cookie"], undefined);
  });
});

test("CSRF generates tokens on safe methods and validates unsafe requests", { timeout: 20_000 }, async () => {
  const server = createServer({
    sessions: { key: Buffer.alloc(64, 21), secure: false },
    csrf: true,
  });
  server.get("/token", (ctx) =>
    json({ token: ctx.csrfToken ?? null, id: ctx.session.id }),
  );
  server.post("/submit", (ctx) => json({ token: ctx.csrfToken ?? null }));

  await withServer(server, async (_base, info) => {
    const request = (requestPath, options = {}) =>
      httpRequest({
        port: info.port,
        path: requestPath,
        method: options.method ?? "GET",
        headers: options.headers,
      });

    let response = await request("/token");
    let setCookie = response.headers["set-cookie"];
    assert.ok(Array.isArray(setCookie));
    let body = JSON.parse(response.body.toString());
    assert.equal(typeof body.token, "string");
    const cookiePair = setCookie[0].split(";", 1)[0];

    response = await request("/token", { headers: { cookie: cookiePair } });
    assert.equal(response.headers["set-cookie"], undefined);
    assert.equal(JSON.parse(response.body.toString()).token, body.token);

    response = await request("/submit", {
      method: "POST",
      headers: { cookie: cookiePair },
    });
    assert.equal(response.status, 403);
    assert.equal(response.headers["cache-control"], "no-store");
    assert.equal(
      JSON.parse(response.body.toString()).detail,
      "CSRF token is missing or invalid",
    );

    response = await request("/submit", {
      method: "POST",
      headers: { cookie: cookiePair, "x-csrf-token": "wrong" },
    });
    assert.equal(response.status, 403);

    response = await request("/submit", {
      method: "POST",
      headers: { cookie: cookiePair, "x-csrf-token": body.token },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers["set-cookie"], undefined);
    assert.equal(JSON.parse(response.body.toString()).token, body.token);

    response = await request("/submit", { method: "POST" });
    assert.equal(response.status, 403);
  });

  const custom = createServer({
    sessions: { key: Buffer.alloc(64, 22), secure: false },
    csrf: { headerName: "x-custom-csrf" },
  });
  custom.get("/token", (ctx) => json({ token: ctx.csrfToken }));
  custom.post("/submit", () => json({ ok: true }));
  await withServer(custom, async (_base, info) => {
    const tokenResponse = await httpRequest({
      port: info.port,
      path: "/token",
    });
    const cookiePair = tokenResponse.headers["set-cookie"][0].split(";", 1)[0];
    const token = JSON.parse(tokenResponse.body.toString()).token;
    let response = await httpRequest({
      port: info.port,
      path: "/submit",
      method: "POST",
      headers: { cookie: cookiePair, "x-custom-csrf": token },
    });
    assert.equal(response.status, 200);
    response = await httpRequest({
      port: info.port,
      path: "/submit",
      method: "POST",
      headers: { cookie: cookiePair, "x-csrf-token": token },
    });
    assert.equal(response.status, 403);
  });

  const noSession = createServer({ csrf: true });
  noSession.get("/token", () => json({ ok: true }));
  await withServer(noSession, async (_base, info) => {
    const response = await httpRequest({
      port: info.port,
      path: "/token",
    });
    assert.equal(response.status, 500);
  });
});

test("flash messages are one-shot, bounded, and require sessions", { timeout: 20_000 }, async () => {
  const server = createServer({
    sessions: { key: Buffer.alloc(64, 31), secure: false },
    flash: { maxMessages: 1, maxMessageBytes: 5 },
  });
  server.get("/flash/set", (ctx) => {
    ctx.flash.push("ok");
    return text("queued");
  });
  server.get("/flash/read", (ctx) =>
    json({
      messages: ctx.flash.messages(),
      length: ctx.flash.length,
      empty: ctx.flash.isEmpty,
    }),
  );
  server.get("/flash/too-large", (ctx) => {
    try {
      ctx.flash.push("123456");
      return json({ code: null });
    } catch (error) {
      return json({
        code: error.code,
        max: error.maxMessageBytes,
      });
    }
  });
  server.get("/flash/too-many", (ctx) => {
    ctx.flash.push("ok");
    try {
      ctx.flash.push("no");
      return json({ code: null });
    } catch (error) {
      return json({
        code: error.code,
        max: error.maxMessages,
      });
    }
  });
  server.get("/flash/seed", (ctx) => {
    ctx.session.set("__keldstone_flash", ["123456", "ok", "extra"]);
    return text("seeded");
  });

  await withServer(server, async (_base, info) => {
    const request = (requestPath, headers = {}) =>
      httpRequest({ port: info.port, path: requestPath, headers });

    let response = await request("/flash/set");
    let setCookie = response.headers["set-cookie"];
    assert.ok(Array.isArray(setCookie));
    const cookiePair = setCookie[0].split(";", 1)[0];

    response = await request("/flash/read", { cookie: cookiePair });
    assert.ok(Array.isArray(response.headers["set-cookie"]));
    assert.deepEqual(JSON.parse(response.body.toString()), {
      messages: ["ok"],
      length: 1,
      empty: false,
    });

    response = await request("/flash/read", { cookie: cookiePair });
    assert.equal(response.headers["set-cookie"], undefined);
    assert.deepEqual(JSON.parse(response.body.toString()), {
      messages: [],
      length: 0,
      empty: true,
    });

    response = await request("/flash/too-large", { cookie: cookiePair });
    assert.deepEqual(JSON.parse(response.body.toString()), {
      code: "message_too_large",
      max: 5,
    });

    response = await request("/flash/too-many", { cookie: cookiePair });
    assert.deepEqual(JSON.parse(response.body.toString()), {
      code: "too_many_messages",
      max: 1,
    });

    response = await request("/flash/seed");
    setCookie = response.headers["set-cookie"];
    assert.ok(Array.isArray(setCookie));
    const seededCookie = setCookie[0].split(";", 1)[0];
    response = await request("/flash/read", { cookie: seededCookie });
    assert.deepEqual(JSON.parse(response.body.toString()), {
      messages: ["ok"],
      length: 1,
      empty: false,
    });
  });

  const noSession = createServer({ flash: true });
  noSession.get("/flash", () => json({ ok: true }));
  await withServer(noSession, async (_base, info) => {
    const response = await httpRequest({
      port: info.port,
      path: "/flash",
    });
    assert.equal(response.status, 500);
    assert.equal(
      JSON.parse(response.body.toString()).detail,
      "flash middleware requires sessions middleware outside it",
    );
  });
});


test("WebSocket upgrades run middleware and carry sessions", { timeout: 20_000 }, async () => {
  const server = createServer({
    sessions: { key: Buffer.alloc(64, 9), secure: false },
  });
  server.get("/session", (ctx) =>
    json({
      user: ctx.session?.get("user") ?? null,
      route: ctx.session?.get("route") ?? null,
    }),
  );
  server.use(async (ctx, next) => {
    ctx.session?.set("user", "ada");
    ctx.locals.set("role", "admin");
    ctx.principal = new Principal("ws-user");
    return withHeaders(await next(), { "x-ws-middleware": "yes" });
  });
  server.websocket(
    "/ws",
    (socket, ctx) => {
      socket.on("message", () => {
        socket.send(
          JSON.stringify({
            user: ctx.session?.get("user") ?? null,
            role: ctx.locals.get("role") ?? null,
            routeMiddleware: ctx.locals.get("route") ?? false,
            principal: ctx.principal?.subject ?? null,
          }),
        );
      });
    },
    {
      middleware: [
        async (ctx, next) => {
          ctx.locals.set("route", true);
          ctx.session?.set("route", "seen");
          return next();
        },
      ],
    },
  );
  server.websocket(
    "/denied",
    () => {},
    {
      middleware: [
        async () => problem(403, "Forbidden", "WebSocket upgrade rejected"),
      ],
    },
  );

  await withServer(server, async (base, info) => {
    const { socket, upgrade } = await openWebSocketWithUpgrade(
      `ws://127.0.0.1:${info.port}/ws`,
    );
    let sessionCookie;
    try {
      assert.ok(upgrade);
      assert.equal(upgrade.headers["x-ws-middleware"], "yes");
      const setCookie = upgrade.headers["set-cookie"];
      const firstCookie = Array.isArray(setCookie) ? setCookie[0] : setCookie;
      assert.ok(firstCookie);
      sessionCookie = firstCookie.split(";", 1)[0];
      const reply = nextWebSocketMessage(socket);
      socket.send("ping");
      const message = await reply;
      const payload = JSON.parse(message.data.toString());
      assert.equal(payload.user, "ada");
      assert.equal(payload.role, "admin");
      assert.equal(payload.routeMiddleware, true);
      assert.equal(payload.principal, "ws-user");
    } finally {
      await closeWebSocket(socket);
    }
    const sessionResponse = await fetch(`${base}/session`, {
      headers: { cookie: sessionCookie },
    });
    assert.deepEqual(await sessionResponse.json(), {
      user: "ada",
      route: "seen",
    });

    const rejected = await new Promise((resolve, reject) => {
      const request = http.request(
        {
          host: "127.0.0.1",
          port: info.port,
          path: "/denied",
          headers: {
            connection: "Upgrade",
            upgrade: "websocket",
            "sec-websocket-version": "13",
            "sec-websocket-key": randomBytes(16).toString("base64"),
          },
        },
        (response) => {
          const chunks = [];
          response.on("data", (chunk) => chunks.push(chunk));
          response.on("end", () => {
            resolve({
              status: response.statusCode,
              body: Buffer.concat(chunks).toString("utf8"),
            });
          });
        },
      );
      request.on("error", reject);
      request.end();
    });
    assert.equal(rejected.status, 403);
    assert.equal(
      JSON.parse(rejected.body).detail,
      "WebSocket upgrade rejected",
    );
  });
});

test("HTTP/1.1 WebSocket routes carry context, subprotocols, and deflate", { timeout: 20_000 }, async () => {
  const server = createServer();
  server.get("/ws/{id}", (ctx) => json({ http: ctx.params.id }));
  server.websocket(
    "/ws/{id}",
    (socket, ctx) => {
      socket.on("message", (data, isBinary) => {
        socket.send(
          JSON.stringify({
            id: ctx.params.id,
            mode: ctx.query.mode ?? null,
            cookie: ctx.cookies.flavor ?? null,
            header: ctx.headers["x-test"] ?? null,
            protocol: socket.protocol,
            binary: isBinary,
            text: Buffer.from(data).toString("utf8"),
          }),
        );
      });
    },
    {
      protocols: ["chat", "superchat"],
      perMessageDeflate: true,
    },
  );
  server.group("/v1", (group) => {
    group.websocket("/ws", (socket) => {
      socket.on("message", (data) => {
        socket.send(`group:${Buffer.from(data).toString("utf8")}`);
      });
    });
  });

  await withServer(server, async (base, info) => {
    const http = await fetch(`${base}/ws/42`);
    assert.equal(http.status, 200);
    assert.deepEqual(await http.json(), { http: "42" });

    const client = await openWebSocket(
      `ws://127.0.0.1:${info.port}/ws/42?mode=echo`,
      {
        protocols: ["other", "superchat", "chat"],
        perMessageDeflate: true,
        headers: { cookie: "flavor=vanilla", "x-test": "yes" },
      },
    );
    try {
      assert.equal(client.protocol, "chat");
      assert.match(client.extensions, /permessage-deflate/);
      const large = "x".repeat(8192);
      const reply = nextWebSocketMessage(client);
      client.send(large);
      const message = await reply;
      assert.equal(message.isBinary, false);
      assert.deepEqual(JSON.parse(message.data.toString()), {
        id: "42",
        mode: "echo",
        cookie: "vanilla",
        header: "yes",
        protocol: "chat",
        binary: false,
        text: large,
      });
    } finally {
      await closeWebSocket(client);
    }

    const grouped = await openWebSocket(
      `ws://127.0.0.1:${info.port}/v1/ws`,
    );
    try {
      const reply = nextWebSocketMessage(grouped);
      grouped.send("hi");
      const message = await reply;
      assert.equal(message.data.toString(), "group:hi");
    } finally {
      await closeWebSocket(grouped);
    }

    await assert.rejects(
      openWebSocket(`ws://127.0.0.1:${info.port}/missing`),
      /Unexpected server response: 404/,
    );
  });
});

test("WebSocket heartbeat and idle timeout options manage connections", { timeout: 20_000 }, async () => {
  const server = createServer();
  server.websocket(
    "/heartbeat",
    () => {
      // Keep the connection open; timers manage heartbeat and idle behavior.
    },
    { heartbeatIntervalMs: 10, idleTimeoutMs: 100 },
  );
  server.websocket(
    "/idle",
    () => {
      // The connection should be closed by the idle timeout.
    },
    { idleTimeoutMs: 30 },
  );

  await withServer(server, async (_base, info) => {
    const heartbeat = await openWebSocket(
      `ws://127.0.0.1:${info.port}/heartbeat`,
    );
    try {
      let pings = 0;
      heartbeat.on("ping", () => {
        pings += 1;
      });
      await new Promise((resolve) => setTimeout(resolve, 80));
      assert.ok(pings > 0);
      assert.equal(heartbeat.readyState, WebSocketClient.OPEN);
    } finally {
      await closeWebSocket(heartbeat);
    }

    const idle = await openWebSocket(`ws://127.0.0.1:${info.port}/idle`);
    const closeCode = await new Promise((resolve, reject) => {
      idle.once("close", (code) => resolve(code));
      idle.once("error", reject);
    });
    assert.equal(closeCode, 1001);
  });
});

test("WebSocket handshake validation returns Problem Details", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.websocket("/ws", () => {
    // Handshake validation is exercised before this handler.
  });
  const key = Buffer.alloc(16, 1).toString("base64");
  await withServer(server, async (_base, info) => {
    const request = (method, headers) =>
      httpRequest({
        port: info.port,
        path: "/ws",
        method,
        headers,
      });

    let response = await request("GET", {
      connection: "Upgrade",
      upgrade: "websocket",
      "sec-websocket-version": "8",
      "sec-websocket-key": key,
    });
    assert.equal(response.status, 426);
    assert.equal(response.headers["sec-websocket-version"], "13");
    assert.equal(
      response.headers["content-type"],
      "application/problem+json",
    );
    assert.equal(
      JSON.parse(response.body.toString()).detail,
      "WebSocket version 13 is required",
    );

    response = await request("GET", {
      connection: "Upgrade",
      upgrade: "websocket",
      "sec-websocket-version": "13",
      "sec-websocket-key": "not-a-key",
    });
    assert.equal(response.status, 400);
    assert.equal(
      JSON.parse(response.body.toString()).detail,
      "invalid WebSocket upgrade request",
    );

    response = await request("POST", {
      connection: "Upgrade",
      upgrade: "websocket",
      "sec-websocket-version": "13",
      "sec-websocket-key": key,
    });
    assert.equal(response.status, 405);
    assert.equal(response.headers.allow, "GET");
    assert.equal(
      JSON.parse(response.body.toString()).detail,
      "WebSocket upgrade requires GET",
    );

    response = await request("GET", {
      connection: "Upgrade",
      upgrade: "websocket",
      "sec-websocket-version": "13",
      "sec-websocket-key": key,
      "content-length": "1",
    });
    assert.equal(response.status, 400);
  });
});

test("route body limits override the server-wide limit", { timeout: 15_000 }, async () => {
  const server = createServer({
    bodyLimitBytes: 1024,
    streamRequestBodies: true,
  });
  server.raw(
    "POST",
    "/raw",
    (ctx) => json({ length: ctx.body?.length ?? 0 }),
    { bodyLimitBytes: 4 },
  );
  server.post("/typed", {
    bodyLimitBytes: 4,
    handler: () => json({ ok: true }),
  });
  server.raw(
    "POST",
    "/stream",
    async (ctx) => {
      const data = await ctx.bodyStream?.readToEnd();
      return json({ length: data?.length ?? 0 });
    },
    { bodyLimitBytes: 3, streamRequestBodies: true },
  );

  await withServer(server, async (_base, info) => {
    const request = (path, body) =>
      httpRequest({
        port: info.port,
        path,
        method: "POST",
        body,
      });

    let response = await request("/raw", "1234");
    assert.equal(response.status, 200);
    assert.deepEqual(JSON.parse(response.body.toString()), { length: 4 });
    response = await request("/raw", "12345");
    assert.equal(response.status, 413);

    response = await request("/typed", "1234");
    assert.equal(response.status, 200);
    response = await request("/typed", "12345");
    assert.equal(response.status, 413);

    response = await request("/stream", "123");
    assert.equal(response.status, 200);
    assert.deepEqual(JSON.parse(response.body.toString()), { length: 3 });
    response = await request("/stream", "1234");
    assert.equal(response.status, 413);
  });
});


test("validation issues expose missing, duplicate, and body invalid_value codes", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/query", {
    query: z.object({ page: z.coerce.number() }),
    handler: (ctx) => json({ page: ctx.query.page }),
  });
  server.post("/body", {
    body: z.object({ name: z.string() }),
    handler: (ctx) => json({ name: ctx.body.name }),
  });
  await withServer(server, async (base) => {
    let response = await fetch(`${base}/query`);
    assert.equal(response.status, 400);
    let problem = await response.json();
    assert.equal(problem.errors[0].pointer, "#/query/page");
    assert.equal(problem.errors[0].code, "missing");

    response = await fetch(`${base}/query?page=1&page=2`);
    assert.equal(response.status, 400);
    problem = await response.json();
    assert.equal(problem.errors[0].pointer, "#/query/page");
    assert.equal(problem.errors[0].code, "duplicate");

    response = await fetch(`${base}/query?page=abc`);
    assert.equal(response.status, 400);
    problem = await response.json();
    assert.equal(problem.errors[0].pointer, "#/query/page");
    assert.equal(problem.errors[0].code, "invalid");

    response = await fetch(`${base}/body`, {
      method: "POST",
      headers: { "content-type": "application/json" },
    });
    assert.equal(response.status, 400);
    problem = await response.json();
    assert.equal(problem.errors[0].pointer, "#/body");
    assert.equal(problem.errors[0].code, "missing");

    response = await fetch(`${base}/body`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "{}",
    });
    assert.equal(response.status, 400);
    problem = await response.json();
    assert.equal(problem.errors[0].pointer, "#/body/name");
    assert.equal(problem.errors[0].code, "invalid_value");

    response = await fetch(`${base}/body`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: '{"name":1}',
    });
    assert.equal(response.status, 400);
    problem = await response.json();
    assert.equal(problem.errors[0].pointer, "#/body/name");
    assert.equal(problem.errors[0].code, "invalid");

    response = await fetch(`${base}/body`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: '{"name":"Ada"}',
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { name: "Ada" });
  });
});


test("encoded fallback route bodies decode before middleware", { timeout: 15_000 }, async () => {
  const server = createServer({
    requestDecompression: { maxBodyBytes: 256 },
  });
  server.use(async (ctx, next) => {
    const before = ctx.headers["content-encoding"] ?? "none";
    const body = ctx.hasBody ? await ctx.readBody() : undefined;
    const response = await next();
    return withHeaders(response, {
      "x-encoding-before": before,
      "x-middleware-body": body?.toString("utf8") ?? "",
    });
  });
  server.fallback((ctx) =>
    json({
      body: ctx.body?.toString("utf8") ?? null,
      encoding: ctx.headers["content-encoding"] ?? null,
    }),
  );
  await withServer(server, async (base) => {
    const payload = JSON.stringify({ missing: true });
    const response = await fetch(`${base}/missing`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "content-encoding": "gzip",
      },
      body: zlib.gzipSync(Buffer.from(payload)),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-encoding-before"), "none");
    assert.equal(
      response.headers.get("x-middleware-body"),
      payload,
    );
    assert.deepEqual(await response.json(), {
      body: payload,
      encoding: null,
    });
  });
});


test("raw streaming requests decode before middleware and preserve streamed handlers", { timeout: 15_000 }, async () => {
  const server = createServer({
    streamRequestBodies: true,
    requestDecompression: { maxBodyBytes: 256 },
  });
  server.use(async (ctx, next) => {
    const before = ctx.headers["content-encoding"] ?? "none";
    const body =
      ctx.path === "/stream-read" && ctx.hasBody
        ? await ctx.readBody()
        : undefined;
    const response = await next();
    return withHeaders(response, {
      "x-encoding-before": before,
      "x-middleware-body": body?.toString("utf8") ?? "",
    });
  });
  for (const path of ["/stream-read", "/stream-pass"]) {
    server.raw(
      "POST",
      path,
      async (ctx) => {
        const body = await ctx.bodyStream?.readToEnd();
        return json({
          body: body?.toString("utf8") ?? null,
          encoding: ctx.headers["content-encoding"] ?? null,
        });
      },
      { streamRequestBodies: true },
    );
  }
  await withServer(server, async (base) => {
    const payload = JSON.stringify({ streamed: true });
    for (const path of ["/stream-read", "/stream-pass"]) {
      const response = await fetch(`${base}${path}`, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "content-encoding": "gzip",
        },
        body: zlib.gzipSync(Buffer.from(payload)),
      });
      assert.equal(response.status, 200);
      assert.equal(response.headers.get("x-encoding-before"), "none");
      assert.equal(
        response.headers.get("x-middleware-body"),
        path === "/stream-read" ? payload : "",
      );
      assert.deepEqual(await response.json(), {
        body: payload,
        encoding: null,
      });
    }
  });
});


test("middleware, stream, and WebSocket failures are isolated per request", { timeout: 15_000 }, async () => {
  const reported = [];
  const server = createServer({
    onError: (error) => reported.push(error),
  });
  server.use(async (ctx, next) => {
    if (ctx.path === "/middleware-fail") {
      throw new Error("middleware secret");
    }
    return next();
  });
  server.raw("POST", "/stream-fail", () =>
    stream(
      (async function* () {
        yield "partial";
        throw new Error("stream secret");
      })(),
    ),
  );
  server.websocket("/ws-fail", () => {
    throw new Error("websocket secret");
  });
  server.get("/ok", () => json({ ok: true }));

  await withServer(server, async (base, info) => {
    let response = await fetch(`${base}/middleware-fail`);
    assert.equal(response.status, 500);
    assert.equal((await response.json()).title, "Internal Server Error");
    response = await fetch(`${base}/ok`);
    assert.equal(response.status, 200);

    await assert.rejects(async () => {
      const failed = await fetch(`${base}/stream-fail`, { method: "POST" });
      assert.equal(failed.status, 200);
      await failed.arrayBuffer();
    });
    response = await fetch(`${base}/ok`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { ok: true });

    const socket = new WebSocketClient(`ws://127.0.0.1:${info.port}/ws-fail`);
    const closeCode = await new Promise((resolve, reject) => {
      socket.once("close", (code) => resolve(code));
      socket.once("error", reject);
    });
    assert.equal(closeCode, 1011);
    response = await fetch(`${base}/ok`);
    assert.equal(response.status, 200);
    assert.ok(reported.some((error) => error.message === "middleware secret"));
    assert.ok(reported.some((error) => error.message === "stream secret"));
    assert.ok(reported.some((error) => error.message === "websocket secret"));
  });
});



test("HTTP/2 server close shuts down open client sessions", { timeout: 15_000 }, async () => {
  const server = createServer({ http2: true });
  server.get("/ok", () => json({ ok: true }));
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const client = http2.connect(`http://127.0.0.1:${info.port}`);
  try {
    await new Promise((resolve, reject) => {
      client.once("connect", resolve);
      client.once("error", reject);
    });
    const request = client.request({ ":path": "/ok" });
    const body = await new Promise((resolve, reject) => {
      const chunks = [];
      request.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
      request.once("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
      request.once("error", reject);
      request.end();
    });
    assert.deepEqual(JSON.parse(body), { ok: true });
    // Keep the client session open and verify server shutdown closes it.
    await new Promise((resolve, reject) => {
      const timer = setTimeout(
        () => reject(new Error("server close timed out")),
        3_000,
      );
      server.close().then(
        () => {
          clearTimeout(timer);
          resolve();
        },
        (error) => {
          clearTimeout(timer);
          reject(error);
        },
      );
    });
  } finally {
    client.destroy();
  }
});

test("HTTP/2 extended CONNECT WebSockets carry middleware context and frames", { timeout: 20_000 }, async () => {
  const server = createServer({ http2: true });
  server.use(async (ctx, next) => {
    ctx.locals.set("ws-middleware", "seen");
    return next();
  });
  server.websocket(
    "/ws",
    (socket, ctx) => {
      socket.send(`ready:${ctx.locals.get("ws-middleware") ?? "missing"}`);
      socket.on("message", (data) => {
        socket.send(`echo:${data.toString()}`);
      });
    },
    { protocols: ["chat"] },
  );
  server.websocket(
    "/denied",
    () => {},
    {
      middleware: [
        async () => problem(403, "Forbidden", "WebSocket upgrade rejected"),
      ],
    },
  );

  const maskedTextFrame = (text) => {
    const payload = Buffer.from(text, "utf8");
    const mask = Buffer.from([1, 2, 3, 4]);
    const masked = Buffer.alloc(payload.length);
    for (let index = 0; index < payload.length; index += 1) {
      masked[index] = payload[index] ^ mask[index % 4];
    }
    if (payload.length < 126) {
      return Buffer.concat([
        Buffer.from([0x81, 0x80 | payload.length]),
        mask,
        masked,
      ]);
    }
    const header = Buffer.alloc(4);
    header[0] = 0x81;
    header[1] = 0x80 | 126;
    header.writeUInt16BE(payload.length, 2);
    return Buffer.concat([header, mask, masked]);
  };

  await withServer(server, async (_base, info) => {
    const client = http2.connect(`http://127.0.0.1:${info.port}`);
    try {
      await new Promise((resolve, reject) => {
        client.once("connect", resolve);
        client.once("error", reject);
      });
      const stream = client.request({
        ":method": "CONNECT",
        ":protocol": "websocket",
        ":path": "/ws",
        "sec-websocket-version": "13",
        "sec-websocket-protocol": "chat",
      });
      const response = await new Promise((resolve, reject) => {
        stream.once("response", resolve);
        stream.once("error", reject);
      });
      assert.equal(response[":status"], 200);
      assert.equal(response["sec-websocket-protocol"], "chat");
      assert.equal(response["sec-websocket-accept"], undefined);

      const messages = [];
      const waiters = [];
      let buffer = Buffer.alloc(0);
      const wake = () => {
        while (waiters.length > 0 && messages.length > 0) {
          waiters.shift()(messages.shift());
        }
      };
      const nextMessage = () =>
        messages.length > 0
          ? Promise.resolve(messages.shift())
          : new Promise((resolve) => {
              waiters.push(resolve);
            });
      const parseFrames = () => {
        while (buffer.length >= 2) {
          const first = buffer[0];
          const second = buffer[1];
          let offset = 2;
          let length = second & 0x7f;
          if (length === 126) {
            if (buffer.length < 4) return;
            length = buffer.readUInt16BE(2);
            offset = 4;
          } else if (length === 127) {
            if (buffer.length < 10) return;
            length = Number(buffer.readBigUInt64BE(2));
            offset = 10;
          }
          const masked = (second & 0x80) !== 0;
          if (masked) {
            if (buffer.length < offset + 4) return;
            offset += 4;
          }
          if (buffer.length < offset + length) return;
          const payload = buffer
            .subarray(offset, offset + length)
            .toString("utf8");
          buffer = buffer.subarray(offset + length);
          if ((first & 0x0f) === 1) {
            messages.push(payload);
            wake();
          }
        }
      };
      stream.on("data", (chunk) => {
        buffer = Buffer.concat([buffer, Buffer.from(chunk)]);
        parseFrames();
      });
      stream.on("error", () => {});

      assert.equal(await nextMessage(), "ready:seen");
      stream.write(maskedTextFrame("hello"));
      assert.equal(await nextMessage(), "echo:hello");

      const denied = client.request({
        ":method": "CONNECT",
        ":protocol": "websocket",
        ":path": "/denied",
        "sec-websocket-version": "13",
      });
      const deniedResponse = await new Promise((resolve, reject) => {
        denied.once("response", resolve);
        denied.once("error", reject);
      });
      assert.equal(deniedResponse[":status"], 403);
      const deniedBody = await new Promise((resolve, reject) => {
        const chunks = [];
        denied.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
        denied.once("end", () =>
          resolve(Buffer.concat(chunks).toString("utf8")),
        );
        denied.once("error", reject);
      });
      assert.equal(JSON.parse(deniedBody).title, "Forbidden");
      stream.close();
      client.destroy();
      await new Promise((resolve) => setTimeout(resolve, 50));
    } finally {
      client.destroy();
    }
  });
});


test("HTTP/2 WebSockets negotiate permessage-deflate and compress frames", { timeout: 20_000 }, async () => {
  const server = createServer({ http2: true });
  server.websocket(
    "/compressed",
    (socket) => {
      socket.on("message", (data) => {
        socket.send(`echo:${data.toString()}`);
      });
    },
    { perMessageDeflate: true },
  );
  await withServer(server, async (_base, info) => {
    const client = http2.connect(`http://127.0.0.1:${info.port}`);
    try {
      await new Promise((resolve, reject) => {
        client.once("connect", resolve);
        client.once("error", reject);
      });
      const stream = client.request({
        ":method": "CONNECT",
        ":protocol": "websocket",
        ":path": "/compressed",
        "sec-websocket-version": "13",
        "sec-websocket-extensions": "permessage-deflate; client_max_window_bits",
      });
      const response = await new Promise((resolve, reject) => {
        stream.once("response", resolve);
        stream.once("error", reject);
      });
      assert.equal(response[":status"], 200);
      assert.match(response["sec-websocket-extensions"] ?? "", /permessage-deflate/);

      let buffer = Buffer.alloc(0);
      const messages = [];
      const waiters = [];
      let compressedFrame = false;
      const wake = () => {
        while (waiters.length > 0 && messages.length > 0) {
          waiters.shift()(messages.shift());
        }
      };
      stream.on("data", (chunk) => {
        buffer = Buffer.concat([buffer, Buffer.from(chunk)]);
        while (buffer.length >= 2) {
          const first = buffer[0];
          const second = buffer[1];
          let offset = 2;
          let length = second & 0x7f;
          if (length === 126) {
            if (buffer.length < 4) return;
            length = buffer.readUInt16BE(2);
            offset = 4;
          } else if (length === 127) {
            if (buffer.length < 10) return;
            length = Number(buffer.readBigUInt64BE(2));
            offset = 10;
          }
          if ((second & 0x80) !== 0) {
            if (buffer.length < offset + 4) return;
            offset += 4;
          }
          if (buffer.length < offset + length) return;
          const payload = buffer.subarray(offset, offset + length);
          buffer = buffer.subarray(offset + length);
          if ((first & 0x0f) !== 1) continue;
          const rsv1 = (first & 0x40) !== 0;
          compressedFrame ||= rsv1;
          messages.push(
            rsv1
              ? zlib
                  .inflateRawSync(
                    Buffer.concat([payload, Buffer.from([0, 0, 0xff, 0xff])]),
                    { finishFlush: zlib.constants.Z_SYNC_FLUSH },
                  )
                  .toString("utf8")
              : payload.toString("utf8"),
          );
          wake();
        }
      });
      const nextMessage = () =>
        messages.length > 0
          ? Promise.resolve(messages.shift())
          : new Promise((resolve) => waiters.push(resolve));

      const text = "x".repeat(1500);
      const compressed = zlib.deflateRawSync(Buffer.from(text), {
        flush: zlib.constants.Z_SYNC_FLUSH,
      });
      const mask = Buffer.from([1, 2, 3, 4]);
      const masked = Buffer.alloc(compressed.length);
      for (let index = 0; index < compressed.length; index += 1) {
        masked[index] = compressed[index] ^ mask[index % 4];
      }
      const header = Buffer.alloc(4);
      header[0] = 0xc1;
      header[1] = 0x80 | 126;
      header.writeUInt16BE(compressed.length, 2);
      stream.write(Buffer.concat([header, mask, masked]));
      assert.equal(await nextMessage(), `echo:${text}`);
      assert.equal(compressedFrame, true);
      stream.close();
      client.destroy();
      await new Promise((resolve) => setTimeout(resolve, 50));
    } finally {
      client.destroy();
    }
  });
});


test("ACME HTTP-01 provisioning completes orders and reuses account credentials", { timeout: 20_000 }, async () => {
  let challengePort = 0;
  let accountJwk;
  let accountUrl = "";
  let accountCreates = 0;
  let jwsVerified = 0;
  let nonceCounter = 0;
  const nonces = new Set();
  let authzStatus = "pending";
  let challengeStatus = "pending";
  let orderStatus = "pending";
  let csrReceived;
  let challengeBody;
  const token = "token-abc";
  const identifier = "example.test";
  const certificatePem = readFileSync(
    new URL("./fixtures/localhost-cert.pem", import.meta.url),
    "utf8",
  );
  let base = "";

  const issueNonce = () => {
    const nonce = `nonce-${(nonceCounter += 1)}`;
    nonces.add(nonce);
    return nonce;
  };
  const readRequestBody = async (request) => {
    const chunks = [];
    for await (const chunk of request) {
      chunks.push(Buffer.from(chunk));
    }
    return Buffer.concat(chunks).toString("utf8");
  };
  const send = (response, status, body, headers = {}) => {
    response.writeHead(status, {
      "replay-nonce": issueNonce(),
      ...headers,
    });
    response.end(body);
  };
  const sendJson = (response, status, value, headers = {}) =>
    send(response, status, JSON.stringify(value), {
      "content-type": "application/json",
      ...headers,
    });

  const mock = http.createServer(async (request, response) => {
    try {
      if (request.method === "GET" && request.url === "/directory") {
        sendJson(response, 200, {
          newNonce: `${base}/new-nonce`,
          newAccount: `${base}/new-account`,
          newOrder: `${base}/new-order`,
        });
        return;
      }
      if (request.method === "HEAD" && request.url === "/new-nonce") {
        send(response, 200, "");
        return;
      }
      if (request.method !== "POST") {
        sendJson(response, 404, { type: "about:blank", status: 404 });
        return;
      }
      const body = JSON.parse(await readRequestBody(request));
      const protectedHeader = JSON.parse(
        Buffer.from(body.protected, "base64url").toString("utf8"),
      );
      const payload =
        body.payload === ""
          ? undefined
          : JSON.parse(
              Buffer.from(body.payload, "base64url").toString("utf8"),
            );
      const expectedUrl = `${base}${request.url}`;
      if (
        protectedHeader.alg !== "ES256" ||
        protectedHeader.url !== expectedUrl ||
        !nonces.delete(protectedHeader.nonce)
      ) {
        sendJson(response, 400, { type: "about:blank", status: 400 });
        return;
      }
      const jwk = protectedHeader.jwk ?? accountJwk;
      if (jwk === undefined) {
        sendJson(response, 400, { type: "about:blank", status: 400 });
        return;
      }
      if (
        protectedHeader.kid !== undefined &&
        protectedHeader.kid !== accountUrl
      ) {
        sendJson(response, 403, { type: "about:blank", status: 403 });
        return;
      }
      const publicKey = createPublicKey({ key: jwk, format: "jwk" });
      const validSignature = cryptoVerify(
        "sha256",
        Buffer.from(`${body.protected}.${body.payload}`),
        { key: publicKey, dsaEncoding: "ieee-p1363" },
        Buffer.from(body.signature, "base64url"),
      );
      if (!validSignature) {
        sendJson(response, 400, { type: "about:blank", status: 400 });
        return;
      }
      jwsVerified += 1;

      if (request.url === "/new-account") {
        accountJwk = protectedHeader.jwk;
        accountUrl = `${base}/account/1`;
        accountCreates += 1;
        sendJson(
          response,
          201,
          { status: "valid" },
          { location: accountUrl, "content-type": "application/json" },
        );
        return;
      }
      if (request.url === "/new-order") {
        orderStatus = "pending";
        authzStatus = "pending";
        challengeStatus = "pending";
        sendJson(
          response,
          201,
          {
            status: "pending",
            identifiers: payload.identifiers,
            authorizations: [`${base}/authz/1`],
            finalize: `${base}/finalize/1`,
          },
          { location: `${base}/order/1` },
        );
        return;
      }
      if (request.url === "/authz/1") {
        sendJson(response, 200, {
          status: authzStatus,
          identifier: { type: "dns", value: identifier },
          challenges: [
            {
              type: "http-01",
              url: `${base}/challenge/1`,
              token,
              status: challengeStatus,
            },
          ],
        });
        return;
      }
      if (request.url === "/challenge/1") {
        const thumbprint = createHash("sha256")
          .update(
            JSON.stringify({
              crv: accountJwk.crv,
              kty: accountJwk.kty,
              x: accountJwk.x,
              y: accountJwk.y,
            }),
          )
          .digest("base64url");
        const expected = `${token}.${thumbprint}`;
        let valid = false;
        try {
          const challenge = await fetch(
            `http://127.0.0.1:${challengePort}/.well-known/acme-challenge/${token}`,
          );
          challengeBody = await challenge.text();
          valid = challenge.ok && challengeBody === expected;
        } catch {
          valid = false;
        }
        authzStatus = valid ? "valid" : "invalid";
        challengeStatus = valid ? "valid" : "invalid";
        sendJson(response, 200, {
          type: "http-01",
          url: `${base}/challenge/1`,
          token,
          status: challengeStatus,
        });
        return;
      }
      if (request.url === "/finalize/1") {
        csrReceived = payload?.csr;
        orderStatus = "valid";
        sendJson(response, 200, {
          status: "valid",
          certificate: `${base}/cert/1`,
        });
        return;
      }
      if (request.url === "/order/1") {
        sendJson(response, 200, {
          status: orderStatus,
          ...(orderStatus === "valid"
            ? { certificate: `${base}/cert/1` }
            : {}),
        });
        return;
      }
      if (request.url === "/cert/1") {
        send(
          response,
          200,
          certificatePem,
          { "content-type": "application/pem-certificate-chain" },
        );
        return;
      }
      sendJson(response, 404, { type: "about:blank", status: 404 });
    } catch (error) {
      response.writeHead(500, { "content-type": "text/plain" });
      response.end(String(error));
    }
  });
  await new Promise((resolve) => mock.listen(0, "127.0.0.1", resolve));
  const address = mock.address();
  base = `http://127.0.0.1:${address.port}`;
  const installed = [];
  let active;
  const server = createServer();
  server.raw("GET", ACME_HTTP01_ROUTE, (ctx) =>
    active.challengeHandler()(ctx),
  );

  try {
    await withServer(server, async (_base, info) => {
      challengePort = info.port;
      active = new AcmeProvisioner({
        directoryUrl: `${base}/directory`,
        domains: [identifier],
        contacts: ["mailto:ops@example.test"],
        termsOfServiceAgreed: true,
        allowInsecureHttp: true,
        pollIntervalMs: 5,
        pollTimeoutMs: 2_000,
        installCertificate: (certificate, key) => {
          installed.push({ certificate, key });
        },
      });
      const result = await active.provision();
      assert.equal(result.certificatePem, certificatePem);
      assert.match(result.privateKeyPem, /^-----BEGIN PRIVATE KEY-----/);
      assert.equal(installed.length, 1);
      assert.equal(installed[0].certificate, certificatePem);
      assert.equal(installed[0].key, result.privateKeyPem);
      assert.equal(accountCreates, 1);
      assert.ok(jwsVerified >= 4);
      assert.ok(csrReceived !== undefined);
      assert.equal(Buffer.from(csrReceived, "base64url")[0], 0x30);
      const csrCheck = spawnSync(
        "openssl",
        ["req", "-inform", "DER", "-verify", "-noout"],
        { input: Buffer.from(csrReceived, "base64url") },
      );
      if (csrCheck.error?.code !== "ENOENT") {
        assert.equal(
          csrCheck.status,
          0,
          csrCheck.stderr?.toString("utf8") ?? "openssl rejected the CSR",
        );
      }
      assert.match(challengeBody, /^token-abc\.[A-Za-z0-9_-]+$/);
      const credentials = JSON.parse(result.accountCredentials);
      assert.equal(credentials.accountUrl, `${base}/account/1`);
      assert.match(credentials.privateKeyPem, /^-----BEGIN PRIVATE KEY-----/);
      assert.equal(active.challenge(token), undefined);

      // A second order reuses the saved account credentials.
      active = new AcmeProvisioner({
        directoryUrl: `${base}/directory`,
        domains: [identifier],
        termsOfServiceAgreed: true,
        accountCredentials: result.accountCredentials,
        allowInsecureHttp: true,
        pollIntervalMs: 5,
        pollTimeoutMs: 2_000,
        installCertificate: (certificate, key) => {
          installed.push({ certificate, key });
        },
      });
      const second = await active.provision();
      assert.equal(second.certificatePem, certificatePem);
      assert.equal(accountCreates, 1);
      assert.equal(installed.length, 2);
    });
  } finally {
    await new Promise((resolve) => mock.close(resolve));
  }

  const noTerms = new AcmeProvisioner({
    directoryUrl: "https://acme.invalid/directory",
    domains: [identifier],
  });
  await assert.rejects(noTerms.provision(), (error) => {
    assert.ok(error instanceof AcmeError);
    assert.equal(error.code, "terms_not_agreed");
    return true;
  });
  const noDomains = new AcmeProvisioner({
    directoryUrl: "https://acme.invalid/directory",
    domains: [],
    termsOfServiceAgreed: true,
  });
  await assert.rejects(noDomains.provision(), (error) => {
    assert.ok(error instanceof AcmeError);
    assert.equal(error.code, "no_domains");
    return true;
  });
  const wildcard = new AcmeProvisioner({
    directoryUrl: "https://acme.invalid/directory",
    domains: ["*.example.test"],
    termsOfServiceAgreed: true,
  });
  await assert.rejects(wildcard.provision(), (error) => {
    assert.ok(error instanceof AcmeError);
    assert.equal(error.code, "invalid_domain");
    return true;
  });
  const insecure = new AcmeProvisioner({
    directoryUrl: "http://acme.invalid/directory",
    domains: [identifier],
    termsOfServiceAgreed: true,
  });
  await assert.rejects(insecure.provision(), (error) => {
    assert.ok(error instanceof AcmeError);
    assert.equal(error.code, "client");
    return true;
  });
});

test("cooperative cancellation tokens observe timeouts and disconnects", { timeout: 15_000 }, async () => {
  let timedOut = false;
  const timeoutServer = createServer({
    requestTimeoutMs: 60,
    cancellation: true,
  });
  timeoutServer.get("/wait", async (ctx) => {
    await ctx.cancellation?.cancelled();
    timedOut = true;
    return json({ ok: true });
  });
  await withServer(timeoutServer, async (base) => {
    const response = await fetch(`${base}/wait`);
    assert.equal(response.status, 504);
    for (let attempt = 0; attempt < 50 && !timedOut; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(timedOut, true);
  });

  let disconnected = false;
  let handlerStarted;
  const started = new Promise((resolve) => {
    handlerStarted = resolve;
  });
  const disconnectServer = createServer({
    requestTimeoutMs: 10_000,
    cancellation: true,
  });
  disconnectServer.get("/wait", async (ctx) => {
    handlerStarted();
    await ctx.cancellation?.cancelled();
    disconnected = true;
    return json({ ok: true });
  });
  const info = await disconnectServer.listen({ host: "127.0.0.1", port: 0 });
  const controller = new AbortController();
  const request = fetch(`http://127.0.0.1:${info.port}/wait`, {
    signal: controller.signal,
  }).catch(() => undefined);
  try {
    await started;
    controller.abort();
    await request;
    for (let attempt = 0; attempt < 50 && !disconnected; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(disconnected, true);
  } finally {
    await disconnectServer.close();
  }
});


test("request-limit middleware bounds concurrency, timeout, and body size", { timeout: 15_000 }, async () => {
  let releaseHold;
  const hold = new Promise((resolve) => {
    releaseHold = resolve;
  });
  let holdStarted;
  const started = new Promise((resolve) => {
    holdStarted = resolve;
  });
  const server = createServer();
  server.use(concurrencyLimit({ maxConcurrent: 1 }));
  server.get("/hold", async () => {
    holdStarted();
    await hold;
    return json({ ok: true });
  });
  server.get("/fast", () => json({ fast: true }));
  await withServer(server, async (base) => {
    const first = fetch(`${base}/hold`);
    await started;
    const denied = await fetch(`${base}/fast`);
    assert.equal(denied.status, 503);
    assert.equal(denied.headers.get("retry-after"), "1");
    assert.equal(
      (await denied.json()).detail,
      "request concurrency limit reached",
    );
    releaseHold();
    assert.equal((await first).status, 200);
    assert.equal((await fetch(`${base}/fast`)).status, 200);
  });

  let queueRelease;
  const queuedHold = new Promise((resolve) => {
    queueRelease = resolve;
  });
  let queuedStarted;
  const queuedStart = new Promise((resolve) => {
    queuedStarted = resolve;
  });
  const queued = createServer();
  queued.use(
    concurrencyLimit({ maxConcurrent: 1, queueTimeoutMs: 20 }),
  );
  queued.get("/hold", async () => {
    queuedStarted();
    await queuedHold;
    return json({ ok: true });
  });
  await withServer(queued, async (base) => {
    const first = fetch(`${base}/hold`);
    await queuedStart;
    const startedAt = performance.now();
    const denied = await fetch(`${base}/hold`);
    assert.equal(denied.status, 503);
    assert.equal((await denied.json()).detail, "request concurrency limit reached");
    assert.ok(performance.now() - startedAt >= 10);
    queueRelease();
    assert.equal((await first).status, 200);
  });

  let timedOut = false;
  const timed = createServer({ cancellation: true });
  timed.get("/slow", {
    middleware: [timeout(30)],
    handler: async (ctx) => {
      await ctx.cancellation?.cancelled();
      timedOut = true;
      return json({ ok: true });
    },
  });
  await withServer(timed, async (base) => {
    const response = await fetch(`${base}/slow`);
    assert.equal(response.status, 504);
    assert.equal(
      (await response.json()).detail,
      "request exceeded its configured timeout",
    );
    for (let attempt = 0; attempt < 50 && !timedOut; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(timedOut, true);
  });

  const limited = createServer();
  limited.use(bodyLimit(4));
  limited.post(
    "/echo",
    {
      body: z.any(),
      handler: (ctx) => json({ length: ctx.body.length }),
    },
  );
  await withServer(limited, async (base) => {
    let response = await fetch(`${base}/echo`, {
      method: "POST",
      headers: { "content-type": "text/plain" },
      body: "four",
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { length: 4 });
    response = await fetch(`${base}/echo`, {
      method: "POST",
      headers: { "content-type": "text/plain" },
      body: "more!",
    });
    assert.equal(response.status, 413);
    assert.equal(
      (await response.json()).detail,
      "request body exceeds the configured limit",
    );
  });
});

test("rate limits enforce windows, key headers, and response headers", { timeout: 15_000 }, async () => {
  const server = createServer({
    rateLimit: { limit: 2, windowMs: 1000, algorithm: "fixed-window" },
  });
  server.get("/data", () => json({ ok: true }));
  await withServer(server, async (_base, info) => {
    const request = (headers = {}) =>
      httpRequest({ port: info.port, path: "/data", headers });

    let response = await request();
    assert.equal(response.status, 200);
    assert.equal(response.headers["ratelimit-limit"], "2");
    assert.equal(response.headers["ratelimit-remaining"], "1");
    assert.equal(response.headers["ratelimit-reset"], "1");

    response = await request();
    assert.equal(response.headers["ratelimit-remaining"], "0");
    response = await request();
    assert.equal(response.status, 429);
    assert.equal(response.headers["ratelimit-limit"], "2");
    assert.equal(response.headers["ratelimit-remaining"], "0");
    assert.equal(response.headers["ratelimit-reset"], "1");
    assert.equal(response.headers["retry-after"], "1");
    assert.equal(
      JSON.parse(response.body.toString()).detail,
      "rate limit exceeded; retry later",
    );
  });

  const keyed = createServer({
    rateLimit: {
      limit: 1,
      windowMs: 10_000,
      keyHeader: "x-api-key",
    },
  });
  keyed.get("/data", () => json({ ok: true }));
  await withServer(keyed, async (_base, info) => {
    const request = (key) =>
      httpRequest({
        port: info.port,
        path: "/data",
        headers: { "x-api-key": key },
      });
    assert.equal((await request("a")).status, 200);
    assert.equal((await request("a")).status, 429);
    assert.equal((await request("b")).status, 200);
  });
});

test("rate limits support sliding windows, token buckets, and custom stores", { timeout: 15_000 }, async () => {
  const sliding = createServer({
    rateLimit: {
      limit: 2,
      windowMs: 120,
      algorithm: "sliding-window-counter",
    },
  });
  sliding.get("/data", () => json({ ok: true }));
  await withServer(sliding, async (_base, info) => {
    const request = () => httpRequest({ port: info.port, path: "/data" });
    assert.equal((await request()).status, 200);
    assert.equal((await request()).status, 200);
    assert.equal((await request()).status, 429);
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.equal((await request()).status, 200);
  });

  const token = createServer({
    rateLimit: {
      limit: 2,
      windowMs: 200,
      algorithm: "token-bucket",
    },
  });
  token.get("/data", () => json({ ok: true }));
  await withServer(token, async (_base, info) => {
    const request = () => httpRequest({ port: info.port, path: "/data" });
    assert.equal((await request()).status, 200);
    assert.equal((await request()).status, 200);
    assert.equal((await request()).status, 429);
    await new Promise((resolve) => setTimeout(resolve, 140));
    assert.equal((await request()).status, 200);
  });

  const failingStore = createServer({
    rateLimit: {
      limit: 1,
      windowMs: 1000,
      store: {
        decide() {
          throw new Error("store unavailable");
        },
      },
    },
  });
  failingStore.get("/data", () => json({ ok: true }));
  await withServer(failingStore, async (_base, info) => {
    const response = await httpRequest({
      port: info.port,
      path: "/data",
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers["ratelimit-limit"], undefined);
  });

  const unsupportedStore = createServer({
    rateLimit: {
      limit: 1,
      windowMs: 1000,
      store: {
        decide() {
          throw new RateLimitStoreError("unsupported", "unsupported");
        },
      },
    },
  });
  unsupportedStore.get("/data", () => json({ ok: true }));
  await withServer(unsupportedStore, async (_base, info) => {
    const response = await httpRequest({
      port: info.port,
      path: "/data",
    });
    assert.equal(response.status, 500);
  });
});

test("health endpoints report liveness and readiness checks", { timeout: 15_000 }, async () => {
  const server = createServer();
  const healthy = new Health()
    .check("database", () => true)
    .check("cache", async () => true);
  const failing = new Health()
    .check("database", () => false)
    .check("throws", () => {
      throw new Error("boom");
    });
  server.serveLiveness("/live");
  server.serveReadiness("/healthy", healthy);
  server.serveReadiness("/failing", failing);

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/live`);
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "application/json");
    assert.equal(response.headers.get("cache-control"), "no-store");
    assert.deepEqual(await response.json(), { status: "ok" });

    response = await fetch(`${base}/healthy`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      status: "ok",
      checks: { database: true, cache: true },
    });

    response = await fetch(`${base}/failing`);
    assert.equal(response.status, 503);
    assert.deepEqual(await response.json(), {
      status: "unavailable",
      checks: { database: false, throws: false },
    });
  });
});

test("metrics record route templates and render Prometheus text", { timeout: 15_000 }, async () => {
  const metrics = new Metrics();
  const server = createServer({ metrics });
  server.get("/users/{id}", (ctx) => json({ id: ctx.params.id }));
  server.get("/metrics", metrics.handler());

  await withServer(server, async (base) => {
    assert.equal((await fetch(`${base}/users/1`)).status, 200);
    assert.equal((await fetch(`${base}/users/2`)).status, 200);
    assert.equal((await fetch(`${base}/missing`)).status, 404);
    assert.equal(
      (await fetch(`${base}/users/1`, { method: "POST" })).status,
      405,
    );

    let response = await fetch(`${base}/metrics`);
    assert.equal(response.status, 200);
    assert.equal(
      response.headers.get("content-type"),
      "text/plain; version=0.0.4; charset=utf-8",
    );
    let body = await response.text();
    assert.ok(body.includes("# HELP keldstone_http_requests_total Total HTTP requests handled."));
    assert.ok(body.includes("# TYPE keldstone_http_request_duration_seconds histogram"));
    assert.ok(
      body.includes(
        'keldstone_http_requests_total{method="GET",route="/users/{id}",status="200"} 2',
      ),
    );
    assert.ok(
      body.includes(
        'keldstone_http_requests_total{method="GET",route="<not-found>",status="404"} 1',
      ),
    );
    assert.ok(
      body.includes(
        'keldstone_http_requests_total{method="POST",route="<method-not-allowed>",status="405"} 1',
      ),
    );
    assert.ok(
      body.includes(
        'keldstone_http_request_duration_seconds_bucket{method="GET",route="/users/{id}",le="+Inf"} 2',
      ),
    );
    assert.ok(
      body.includes(
        'keldstone_http_request_duration_seconds_count{method="GET",route="/users/{id}"} 2',
      ),
    );

    response = await fetch(`${base}/metrics`);
    body = await response.text();
    assert.ok(
      body.includes(
        'keldstone_http_requests_total{method="GET",route="/metrics",status="200"} 1',
      ),
    );
  });
});

test("auth extractors parse bearer, basic, and API key values", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/bearer", (ctx) =>
    json({ token: ctx.auth.bearer().token }),
  );
  server.get("/optional-bearer", (ctx) =>
    json({ token: ctx.auth.optionalBearer()?.token ?? null }),
  );
  server.get("/basic", (ctx) => {
    const credentials = ctx.auth.basic();
    return json({
      username: credentials.username,
      password: credentials.password,
    });
  });
  server.get("/header-key", (ctx) =>
    json({ key: ctx.auth.apiKey("x-api-key").value }),
  );
  server.get("/query-key", (ctx) =>
    json({ key: ctx.auth.apiKey({ query: "api_key" }).value }),
  );
  server.get("/cookie-key", (ctx) =>
    json({ key: ctx.auth.apiKey({ cookie: "api_key" }).value }),
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/bearer`, {
      headers: { authorization: "bearer abc.def" },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { token: "abc.def" });

    response = await fetch(`${base}/bearer`);
    assert.equal(response.status, 400);
    let problem = await response.json();
    assert.equal(problem.errors[0].pointer, "#/headers/authorization");
    assert.equal(problem.errors[0].code, "missing");

    response = await fetch(`${base}/bearer`, {
      headers: { authorization: "Token abc" },
    });
    assert.equal(response.status, 400);
    problem = await response.json();
    assert.equal(problem.errors[0].pointer, "#/headers/authorization");
    assert.equal(problem.errors[0].code, "invalid");

    response = await fetch(`${base}/optional-bearer`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { token: null });
    response = await fetch(`${base}/optional-bearer`, {
      headers: { authorization: "Bearer " },
    });
    assert.equal(response.status, 400);

    const encoded = Buffer.from("ada:secret").toString("base64");
    response = await fetch(`${base}/basic`, {
      headers: { authorization: `Basic ${encoded}` },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      username: "ada",
      password: "secret",
    });
    response = await fetch(`${base}/basic`, {
      headers: { authorization: "Basic !!!" },
    });
    assert.equal(response.status, 400);
    assert.equal(
      (await response.json()).errors[0].code,
      "invalid",
    );

    response = await fetch(`${base}/header-key`, {
      headers: { "x-api-key": "key-1" },
    });
    assert.deepEqual(await response.json(), { key: "key-1" });
    response = await fetch(`${base}/header-key`);
    assert.equal(response.status, 400);
    assert.equal(
      (await response.json()).errors[0].pointer,
      "#/headers/x-api-key",
    );

    response = await fetch(`${base}/query-key?api_key=key-2`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { key: "key-2" });
    response = await fetch(`${base}/query-key?api_key=a&api_key=b`);
    assert.equal(response.status, 400);
    assert.equal(
      (await response.json()).errors[0].code,
      "duplicate",
    );

    response = await fetch(`${base}/cookie-key`, {
      headers: { cookie: "api_key=key-3" },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { key: "key-3" });
    response = await fetch(`${base}/cookie-key`, {
      headers: { cookie: "api_key=" },
    });
    assert.equal(response.status, 400);
  });
});

test("authorization guards enforce principals, roles, scopes, and challenges", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.use(async (ctx, next) => {
    const user = ctx.headers["x-user"];
    if (user === "admin") {
      ctx.principal = new Principal("admin-1", {
        issuer: "test",
        roles: ["admin"],
        scopes: ["read", "write"],
      });
    } else if (user === "user") {
      ctx.principal = new Principal("user-1", {
        roles: ["user"],
        scopes: ["read"],
      });
    }
    return next();
  });
  server.get("/private", {
    guards: [requireAuthenticated({ challenge: "Bearer" })],
    handler: (ctx) => json({ subject: ctx.principal?.subject ?? null }),
  });
  server.get("/admin", {
    guards: [requireRole("admin", { challenge: "Bearer" })],
    handler: (ctx) => json({ subject: ctx.principal?.subject ?? null }),
  });
  server.get("/write", {
    guards: [requireScope("write")],
    handler: (ctx) => json({ subject: ctx.principal?.subject ?? null }),
  });
  server.get("/custom", {
    guards: [requireRole("admin", { detail: "admins only" })],
    handler: () => json({ ok: true }),
  });

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/private`);
    assert.equal(response.status, 401);
    assert.equal(response.headers.get("www-authenticate"), "Bearer");
    assert.deepEqual(await response.json(), {
      type: "about:blank",
      title: "Unauthorized",
      status: 401,
      detail: "authentication is required",
    });

    response = await fetch(`${base}/private`, {
      headers: { "x-user": "user" },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { subject: "user-1" });

    response = await fetch(`${base}/admin`, {
      headers: { "x-user": "user" },
    });
    assert.equal(response.status, 403);
    assert.equal((await response.json()).detail, "authorization denied");
    response = await fetch(`${base}/admin`, {
      headers: { "x-user": "admin" },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { subject: "admin-1" });

    response = await fetch(`${base}/write`, {
      headers: { "x-user": "user" },
    });
    assert.equal(response.status, 403);
    response = await fetch(`${base}/write`, {
      headers: { "x-user": "admin" },
    });
    assert.equal(response.status, 200);

    response = await fetch(`${base}/custom`, {
      headers: { "x-user": "user" },
    });
    assert.equal(response.status, 403);
    assert.equal((await response.json()).detail, "admins only");
  });
});

test("tracing emits final request events and isolates callback failures", { timeout: 15_000 }, async () => {
  const events = [];
  const server = createServer({
    requestId: { header: "x-trace-id" },
    tracing: (event) => {
      events.push(event);
      if (event.path === "/throw") {
        throw new Error("logger failed");
      }
    },
  });
  server.get("/users/{id}", () => json({ ok: true }));
  server.get("/throw", () => json({ ok: true }));

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/users/42?ignored=1`);
    assert.equal(response.status, 200);
    const requestId = response.headers.get("x-trace-id");
    assert.ok(requestId);
    await fetch(`${base}/missing`);
    response = await fetch(`${base}/throw`);
    assert.equal(response.status, 200);

    assert.equal(events.length, 3);
    assert.equal(events[0].method, "GET");
    assert.equal(events[0].path, "/users/42");
    assert.equal(events[0].status, 200);
    assert.equal(events[0].requestId, requestId);
    assert.ok(Number.isFinite(events[0].latencyMs));
    assert.ok(events[0].latencyMs >= 0);
    assert.equal(events[1].path, "/missing");
    assert.equal(events[1].status, 404);
    assert.equal(events[2].path, "/throw");
    assert.equal(events[2].status, 200);
  });

  assert.equal(
    formatRequestTrace({
      method: "GET",
      path: "/x",
      status: 200,
      latencyMs: 1.234,
    }),
    "GET /x 200 1.23ms",
  );
});

test("response cache serves hits, weak ETags, conditional GET, and HEAD", { timeout: 15_000 }, async () => {
  let calls = 0;
  const server = createServer();
  server.use(responseCache({ ttlMs: 5_000 }));
  server.get("/cached", () => {
    calls += 1;
    return json({ calls });
  });

  await withServer(server, async (base, info) => {
    let response = await fetch(`${base}/cached`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { calls: 1 });
    const etag = response.headers.get("etag");
    assert.match(etag, /^W\/"[0-9a-f]{64}"$/);

    response = await fetch(`${base}/cached`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { calls: 1 });
    assert.equal(response.headers.get("etag"), etag);
    assert.equal(response.headers.get("age"), "0");

    const head = await fetch(`${base}/cached`, { method: "HEAD" });
    assert.equal(head.status, 200);
    assert.equal(await head.text(), "");
    assert.equal(Number(head.headers.get("content-length")), 11);
    assert.equal(head.headers.get("etag"), etag);
    assert.equal(calls, 1);

    const conditional = await httpRequest({
      port: info.port,
      path: "/cached",
      headers: { "if-none-match": etag },
    });
    assert.equal(conditional.status, 304);
    assert.equal(conditional.body.length, 0);
    assert.equal(conditional.headers.etag, etag);
    assert.equal(calls, 1);

    response = await fetch(`${base}/cached`, {
      headers: { "cache-control": "no-cache" },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { calls: 2 });

    response = await fetch(`${base}/cached`);
    assert.deepEqual(await response.json(), { calls: 1 });

    response = await fetch(`${base}/cached`, {
      headers: { range: "bytes=0-1" },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { calls: 3 });
  });
});

test("response cache respects Vary, authentication bypass, expiry, and store failures", { timeout: 15_000 }, async () => {
  let calls = 0;
  const server = createServer();
  server.use(
    responseCache({
      ttlMs: 5_000,
      varyHeaders: ["accept-language"],
    }),
  );
  server.get("/vary", (ctx) => {
    calls += 1;
    return json({
      calls,
      language: ctx.headers["accept-language"] ?? null,
    });
  });

  await withServer(server, async (base) => {
    const request = (language) =>
      fetch(`${base}/vary`, {
        headers: { "accept-language": language },
      });
    assert.deepEqual(await (await request("en")).json(), {
      calls: 1,
      language: "en",
    });
    assert.deepEqual(await (await request("fr")).json(), {
      calls: 2,
      language: "fr",
    });
    assert.deepEqual(await (await request("en")).json(), {
      calls: 1,
      language: "en",
    });
  });

  let unvariedCalls = 0;
  const unvaried = createServer();
  unvaried.use(responseCache({ ttlMs: 5_000 }));
  unvaried.get("/vary", () => {
    unvariedCalls += 1;
    return json(
      { calls: unvariedCalls },
      { headers: { vary: "accept" } },
    );
  });
  await withServer(unvaried, async (base) => {
    await (await fetch(`${base}/vary`)).json();
    await (await fetch(`${base}/vary`)).json();
    assert.equal(unvariedCalls, 2);
  });

  let producedCalls = 0;
  const produced = createServer();
  produced.use(responseCache({ ttlMs: 5_000 }));
  produced.get("/produced", {
    produces: ["application/json"],
    handler: () => {
      producedCalls += 1;
      return json({ calls: producedCalls });
    },
  });
  await withServer(produced, async (base) => {
    await (await fetch(`${base}/produced`)).json();
    await (await fetch(`${base}/produced`)).json();
    assert.equal(producedCalls, 2);
  });

  let authCalls = 0;
  const auth = createServer();
  auth.use(responseCache({ ttlMs: 5_000 }));
  auth.get("/auth", () => {
    authCalls += 1;
    return json({ calls: authCalls });
  });
  await withServer(auth, async (base) => {
    let response = await fetch(`${base}/auth`, {
      headers: { authorization: "Bearer token" },
    });
    assert.deepEqual(await response.json(), { calls: 1 });
    response = await fetch(`${base}/auth`, {
      headers: { authorization: "Bearer token" },
    });
    assert.deepEqual(await response.json(), { calls: 2 });
    response = await fetch(`${base}/auth`);
    assert.deepEqual(await response.json(), { calls: 3 });
    response = await fetch(`${base}/auth`);
    assert.deepEqual(await response.json(), { calls: 3 });
  });

  const failingStore = createServer();
  failingStore.use(
    responseCache({
      ttlMs: 5_000,
      store: {
        get() {
          throw new Error("cache get failed");
        },
        put() {
          throw new Error("cache put failed");
        },
      },
    }),
  );
  let storeCalls = 0;
  failingStore.get("/store", () => {
    storeCalls += 1;
    return json({ calls: storeCalls });
  });
  await withServer(failingStore, async (base) => {
    let response = await fetch(`${base}/store`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { calls: 1 });
    response = await fetch(`${base}/store`);
    assert.deepEqual(await response.json(), { calls: 2 });
  });

  let expiryCalls = 0;
  const expiring = createServer();
  expiring.use(responseCache({ ttlMs: 80 }));
  expiring.get("/expire", () => {
    expiryCalls += 1;
    return json({ calls: expiryCalls });
  });
  await withServer(expiring, async (base) => {
    assert.deepEqual(await (await fetch(`${base}/expire`)).json(), {
      calls: 1,
    });
    await new Promise((resolve) => setTimeout(resolve, 120));
    assert.deepEqual(await (await fetch(`${base}/expire`)).json(), {
      calls: 2,
    });
  });
});

test("response cache bypasses credential headers and caches anonymous requests", { timeout: 15_000 }, async () => {
  let calls = 0;
  const server = createServer();
  server.use(responseCache({ ttlMs: 5_000 }));
  server.get("/credentials", () => json({ calls: ++calls }));

  await withServer(server, async (_base, info) => {
    const request = async (headers = {}) => {
      const response = await httpRequest({
        port: info.port,
        path: "/credentials",
        headers,
      });
      assert.equal(response.status, 200);
      return JSON.parse(response.body.toString("utf8")).calls;
    };

    assert.equal(await request(), 1);
    assert.equal(await request(), 1);
    assert.equal(await request({ "x-api-key": "key-a" }), 2);
    assert.equal(await request({ "x-api-key": "key-a" }), 3);
    assert.equal(await request({ "x-api-key": "key-b" }), 4);
    assert.equal(await request({ authorization: "Bearer token" }), 5);
    assert.equal(await request({ cookie: "sid=1" }), 6);
    assert.equal(
      await request({ "proxy-authorization": "Basic dXNlcjpwYXNz" }),
      7,
    );
    assert.equal(await request(), 1);
  });

  let customCalls = 0;
  const custom = createServer();
  custom.use(
    responseCache({
      ttlMs: 5_000,
      credentialHeaders: ["X-Tenant-Token"],
    }),
  );
  custom.get("/custom", () => json({ calls: ++customCalls }));
  await withServer(custom, async (_base, info) => {
    const request = async (headers = {}) => {
      const response = await httpRequest({
        port: info.port,
        path: "/custom",
        headers,
      });
      assert.equal(response.status, 200);
      return JSON.parse(response.body.toString("utf8")).calls;
    };

    assert.equal(await request({ "x-tenant-token": "token-a" }), 1);
    assert.equal(await request({ "x-tenant-token": "token-a" }), 2);
    assert.equal(await request({ "x-tenant-token": "token-b" }), 3);
    assert.equal(await request({ "x-request-id": "a" }), 4);
    assert.equal(await request({ "x-request-id": "b" }), 4);
  });
});

test("response cache partitions authenticated entries by credential headers", { timeout: 15_000 }, async () => {
  let calls = 0;
  const server = createServer();
  server.use(
    responseCache({
      ttlMs: 5_000,
      cacheAuthenticated: true,
      credentialHeaders: ["x-tenant-token"],
    }),
  );
  server.get("/authenticated", () => json({ calls: ++calls }));

  await withServer(server, async (_base, info) => {
    const request = async (headers = {}) => {
      const response = await httpRequest({
        port: info.port,
        path: "/authenticated",
        headers,
      });
      assert.equal(response.status, 200);
      return JSON.parse(response.body.toString("utf8")).calls;
    };

    assert.equal(await request({ "x-api-key": "key-a" }), 1);
    assert.equal(await request({ "x-api-key": "key-a" }), 1);
    assert.equal(await request({ "x-api-key": "key-b" }), 2);
    assert.equal(await request({ "x-api-key": "key-b" }), 2);
    assert.equal(await request({ "x-api-key": "key-a" }), 1);

    assert.equal(await request({ "x-tenant-token": "token-a" }), 3);
    assert.equal(await request({ "x-tenant-token": "token-a" }), 3);
    assert.equal(await request({ "x-tenant-token": "token-b" }), 4);
    assert.equal(
      await request({ "x-api-key": "key-a", "x-tenant-token": "token-a" }),
      5,
    );
    assert.equal(
      await request({ "x-api-key": "key-a", "x-tenant-token": "token-a" }),
      5,
    );

    assert.equal(
      await request({ "proxy-authorization": "Basic dXNlcjE6cGFzcw==" }),
      6,
    );
    assert.equal(
      await request({ "proxy-authorization": "Basic dXNlcjI6cGFzcw==" }),
      7,
    );
    assert.equal(await request({ cookie: "sid=a" }), 8);
    assert.equal(await request({ cookie: "sid=a" }), 8);
    assert.equal(await request({ cookie: "sid=b" }), 9);

    assert.equal(await request(), 10);
    assert.equal(await request(), 10);
  });
});

test("response cache bypasses and partitions verified principals", { timeout: 15_000 }, async () => {
  const principalFor = (headers) => {
    const user = headers["x-test-user"];
    if (typeof user !== "string") {
      return undefined;
    }
    const role = headers["x-test-role"];
    return new Principal(user, {
      roles: typeof role === "string" ? [role] : [],
      claims: { tenant: headers["x-tenant"] ?? "default" },
    });
  };

  let bypassCalls = 0;
  const bypassServer = createServer();
  bypassServer.use(async (ctx, next) => {
    ctx.principal = principalFor(ctx.headers);
    return next();
  });
  bypassServer.use(responseCache({ ttlMs: 5_000 }));
  bypassServer.get("/principal", () => json({ calls: ++bypassCalls }));
  await withServer(bypassServer, async (_base, info) => {
    const request = async (headers = {}) => {
      const response = await httpRequest({
        port: info.port,
        path: "/principal",
        headers,
      });
      assert.equal(response.status, 200);
      return JSON.parse(response.body.toString("utf8")).calls;
    };

    assert.equal(await request({ "x-test-user": "alice" }), 1);
    assert.equal(await request({ "x-test-user": "alice" }), 2);
    assert.equal(await request({ "x-test-user": "bob" }), 3);
    assert.equal(await request(), 4);
    assert.equal(await request(), 4);
  });

  let authCalls = 0;
  const authServer = createServer();
  authServer.use(async (ctx, next) => {
    ctx.principal = principalFor(ctx.headers);
    return next();
  });
  authServer.use(
    responseCache({ ttlMs: 5_000, cacheAuthenticated: true }),
  );
  authServer.get("/principal", () => json({ calls: ++authCalls }));
  await withServer(authServer, async (_base, info) => {
    const request = async (headers = {}) => {
      const response = await httpRequest({
        port: info.port,
        path: "/principal",
        headers,
      });
      assert.equal(response.status, 200);
      return JSON.parse(response.body.toString("utf8")).calls;
    };

    assert.equal(
      await request({ "x-test-user": "alice", "x-test-role": "admin" }),
      1,
    );
    assert.equal(
      await request({ "x-test-user": "alice", "x-test-role": "admin" }),
      1,
    );
    assert.equal(
      await request({ "x-test-user": "alice", "x-test-role": "user" }),
      2,
    );
    assert.equal(
      await request({ "x-test-user": "bob", "x-test-role": "admin" }),
      3,
    );
    assert.equal(
      await request({
        "x-test-user": "alice",
        "x-test-role": "admin",
        "x-api-key": "key-a",
      }),
      4,
    );
    assert.equal(await request(), 5);
    assert.equal(await request(), 5);
    assert.equal(
      await request({
        "x-test-user": "alice",
        "x-test-role": "admin",
        "x-api-key": "key-a",
      }),
      4,
    );
  });
});

test("response cache rejects qualified, zero, and malformed response Cache-Control directives", { timeout: 20_000 }, async () => {
  const directives = [
    'private="Set-Cookie", max-age=60',
    'private="Set-Cookie, Authorization", max-age=60',
    'PRIVATE="Set-Cookie", MAX-AGE=60',
    "private",
    "private, max-age=60",
    'no-cache="Set-Cookie"',
    "NO-CACHE",
    "no-store",
    "No-Store",
    "no-store=anything",
    "max-age=0",
    "Max-Age=0",
    'max-age="0"',
    "max-age=000",
    "max-age=+0",
    "max-age",
    "max-age=",
    "max-age=abc",
    "max-age=-1",
    "max-age=1.5",
    "max-age=0x10",
    "max-age=18446744073709551616",
    'max-age=""',
    "max-age=60, max-age=0",
    "s-maxage=0",
    's-maxage="0", max-age=60',
    "s-maxage=bogus",
    'private="Set-Cookie',
    'max-age=60, "unterminated',
    "=0",
    "max-age=60, =0",
    'max-age=60, foo="a,b", private',
  ];

  for (const directive of directives) {
    let calls = 0;
    const server = createServer();
    server.use(responseCache({ ttlMs: 5_000 }));
    server.get("/item", () => {
      calls += 1;
      return json({ calls }, { headers: { "cache-control": directive } });
    });

    await withServer(server, async (_base, info) => {
      const first = await httpRequest({ port: info.port, path: "/item" });
      assert.equal(first.status, 200);
      const second = await httpRequest({ port: info.port, path: "/item" });
      assert.equal(second.status, 200);
      assert.equal(
        calls,
        2,
        `Cache-Control: ${directive} must not be shared-cached`,
      );
      assert.equal(
        second.headers.age,
        undefined,
        `Cache-Control: ${directive} must not produce a cache hit`,
      );
    });
  }
});

test("response cache keeps ordinary response Cache-Control directives cacheable", { timeout: 20_000 }, async () => {
  const directives = [
    "public, max-age=60",
    "max-age=60, s-maxage=3600",
    'public, max-age="60"',
    "immutable, max-age=31536000",
    "must-revalidate, max-age=60",
    "no-transform, max-age=60",
    "stale-while-revalidate=30, max-age=60",
    "public",
    "max-age=+60",
    "max-age=18446744073709551615",
    'max-age=60, foo="a,b"',
    "",
  ];

  for (const directive of directives) {
    let calls = 0;
    const server = createServer();
    server.use(responseCache({ ttlMs: 5_000 }));
    server.get("/item", () => {
      calls += 1;
      return json({ calls }, { headers: { "cache-control": directive } });
    });

    await withServer(server, async (_base, info) => {
      const first = await httpRequest({ port: info.port, path: "/item" });
      assert.equal(first.status, 200);
      const second = await httpRequest({ port: info.port, path: "/item" });
      assert.equal(second.status, 200);
      assert.equal(
        calls,
        1,
        `Cache-Control: ${directive} should remain cacheable`,
      );
      assert.notEqual(
        second.headers.age,
        undefined,
        `Cache-Control: ${directive} should produce a cache hit`,
      );
    });
  }
});

test("response cache honors request Cache-Control zero, qualified, and malformed bypasses", { timeout: 20_000 }, async () => {
  let calls = 0;
  const server = createServer();
  server.use(responseCache({ ttlMs: 5_000 }));
  server.get("/item", () => json({ calls: ++calls }));

  await withServer(server, async (_base, info) => {
    const request = async (cacheControl) => {
      const headers =
        cacheControl === undefined ? {} : { "cache-control": cacheControl };
      const response = await httpRequest({
        port: info.port,
        path: "/item",
        headers,
      });
      assert.equal(response.status, 200);
      return {
        calls: JSON.parse(response.body.toString("utf8")).calls,
        headers: response.headers,
      };
    };

    const first = await request();
    assert.equal(first.calls, 1);
    const hit = await request();
    assert.equal(hit.calls, 1);
    assert.notEqual(hit.headers.age, undefined);

    const bypasses = [
      'no-cache="Set-Cookie"',
      "MAX-AGE=0",
      "no-store",
      "No-Store",
      "no-store=anything",
      "no-cache",
      "NO-CACHE",
      'no-cache="field"',
      "max-age=0",
      'max-age="0"',
      "max-age=000",
      "max-age=+0",
      "max-age",
      "max-age=",
      "max-age=abc",
      "max-age=-1",
      "max-age=1.5",
      "max-age=0x10",
      "max-age=18446744073709551616",
      'max-age=""',
      "max-age=60, max-age=0",
      "max-age=60, no-cache",
      'max-age="0',
      "=0",
      "max-age=60, =0",
      'max-age=60, "unterminated',
    ];
    let expected = 1;
    for (const directive of bypasses) {
      expected += 1;
      const response = await request(directive);
      assert.equal(
        response.calls,
        expected,
        `Cache-Control: ${directive} must bypass the cache`,
      );
      assert.equal(
        response.headers.age,
        undefined,
        `Cache-Control: ${directive} must not produce a cache hit`,
      );
    }

    const hits = [
      "public, max-age=60",
      "max-age=60, s-maxage=0",
      "private",
      "s-maxage=0",
      'max-age="60"',
      "max-age=+60",
      "max-age=18446744073709551615",
      "no-transform, max-age=60",
      "stale-while-revalidate=30, max-age=60",
      'max-age=60, foo="a,b"',
    ];
    for (const directive of hits) {
      const response = await request(directive);
      assert.equal(
        response.calls,
        1,
        `Cache-Control: ${directive} must not bypass the cache`,
      );
      assert.notEqual(
        response.headers.age,
        undefined,
        `Cache-Control: ${directive} must produce a cache hit`,
      );
    }
    assert.equal(calls, expected);
  });
});

test("idempotency middleware replays completed requests and rejects mismatches", { timeout: 15_000 }, async () => {
  let calls = 0;
  const server = createServer();
  server.use(idempotency());
  server.post("/orders", {
    body: z.any(),
    handler: (ctx) => {
      calls += 1;
      return json({ calls, body: ctx.body });
    },
  });
  server.get("/orders", () => json({ calls }));

  const payload = JSON.stringify({ item: "a" });
  const send = (base, key, body = payload) =>
    fetch(`${base}/orders`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        ...(key === undefined ? {} : { "idempotency-key": key }),
      },
      body,
    });

  await withServer(server, async (base) => {
    let response = await send(base, "key-1");
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("idempotent-replayed"), null);
    assert.deepEqual(await response.json(), {
      calls: 1,
      body: { item: "a" },
    });

    response = await send(base, "key-1");
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("idempotent-replayed"), "true");
    assert.deepEqual(await response.json(), {
      calls: 1,
      body: { item: "a" },
    });

    response = await send(base, "key-1", JSON.stringify({ item: "b" }));
    assert.equal(response.status, 422);
    assert.equal(
      (await response.json()).detail,
      "Idempotency-Key was reused with a different request",
    );
    assert.equal(calls, 1);

    response = await send(base, undefined);
    assert.equal(response.status, 400);
    assert.equal(
      (await response.json()).detail,
      "Idempotency-Key is required",
    );
    assert.equal(calls, 1);

    response = await send(base, "x".repeat(256));
    assert.equal(response.status, 400);
    assert.equal(
      (await response.json()).detail,
      "Idempotency-Key is malformed",
    );
    assert.equal(calls, 1);

    response = await fetch(`${base}/orders`);
    assert.equal(response.status, 200);
  });

  let streamCalls = 0;
  const streamServer = createServer({ streamRequestBodies: true });
  streamServer.use(idempotency());
  streamServer.raw(
    "POST",
    "/stream",
    () => {
      streamCalls += 1;
      return json({ ok: true });
    },
    { streamRequestBodies: true },
  );
  await withServer(streamServer, async (base) => {
    const response = await fetch(`${base}/stream`, {
      method: "POST",
      headers: {
        "idempotency-key": "stream-1",
        "content-type": "text/plain",
      },
      body: "payload",
    });
    assert.equal(response.status, 400);
    assert.equal(
      (await response.json()).detail,
      "idempotency requires a buffered request body",
    );
    assert.equal(streamCalls, 0);
  });
});

test("idempotency middleware handles in-progress claims, scopes, and optional keys", { timeout: 15_000 }, async () => {
  let calls = 0;
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  let started;
  const startedPromise = new Promise((resolve) => {
    started = resolve;
  });
  const server = createServer();
  server.use(idempotency());
  server.post("/slow", {
    body: z.any(),
    handler: async () => {
      calls += 1;
      started();
      await gate;
      return json({ calls });
    },
  });
  const send = (base) =>
    fetch(`${base}/slow`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "idempotency-key": "slow-1",
      },
      body: '{"x":1}',
    });
  await withServer(server, async (base) => {
    const first = send(base);
    await startedPromise;
    const concurrent = await send(base);
    assert.equal(concurrent.status, 409);
    assert.equal(
      (await concurrent.json()).detail,
      "a request with this Idempotency-Key is in progress",
    );
    assert.match(concurrent.headers.get("retry-after"), /^\d+$/);
    release();
    const completed = await first;
    assert.equal(completed.status, 200);
    assert.deepEqual(await completed.json(), { calls: 1 });
    const replayed = await send(base);
    assert.equal(replayed.headers.get("idempotent-replayed"), "true");
    assert.deepEqual(await replayed.json(), { calls: 1 });
  });

  let optionalCalls = 0;
  const optional = createServer();
  optional.use(idempotency({ required: false }));
  optional.post("/optional", {
    body: z.any(),
    handler: () => {
      optionalCalls += 1;
      return json({ calls: optionalCalls });
    },
  });
  await withServer(optional, async (base) => {
    const request = (key) =>
      fetch(`${base}/optional`, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          ...(key === undefined ? {} : { "idempotency-key": key }),
        },
        body: "{}",
      });
    assert.deepEqual(await (await request()).json(), { calls: 1 });
    assert.deepEqual(await (await request()).json(), { calls: 2 });
    assert.deepEqual(await (await request("k")).json(), { calls: 3 });
    assert.deepEqual(await (await request("k")).json(), { calls: 3 });
  });

  let scopedCalls = 0;
  const scoped = createServer();
  scoped.use(async (ctx, next) => {
    const user = ctx.headers["x-user"];
    if (user === "a" || user === "b") {
      ctx.principal = new Principal(user);
    }
    return next();
  });
  scoped.use(idempotency());
  scoped.post("/scoped", {
    body: z.any(),
    handler: () => {
      scopedCalls += 1;
      return json({ calls: scopedCalls });
    },
  });
  await withServer(scoped, async (base) => {
    const request = (user) =>
      fetch(`${base}/scoped`, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "idempotency-key": "shared",
          "x-user": user,
        },
        body: "{}",
      });
    assert.deepEqual(await (await request("a")).json(), { calls: 1 });
    assert.deepEqual(await (await request("b")).json(), { calls: 2 });
    const replay = await request("a");
    assert.equal(replay.headers.get("idempotent-replayed"), "true");
    assert.deepEqual(await replay.json(), { calls: 1 });
  });
});

test("idempotency store keys unambiguously encode namespace, scope, and key", { timeout: 15_000 }, async () => {
  let calls = 0;
  const scoped = createServer();
  scoped.use(
    idempotency({
      namespace: "api",
      scope: (ctx) => {
        const value = ctx.headers["x-scope"];
        return Array.isArray(value) ? value[0] : (value ?? "");
      },
    }),
  );
  scoped.post("/items", {
    body: z.any(),
    handler: () => {
      calls += 1;
      return json({ calls });
    },
  });
  await withServer(scoped, async (base) => {
    const request = (scope, key) =>
      fetch(`${base}/items`, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "idempotency-key": key,
          "x-scope": scope,
        },
        body: "{}",
      });
    let response = await request("user:1", "abc");
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("idempotent-replayed"), null);
    assert.deepEqual(await response.json(), { calls: 1 });

    // The legacy colon-delimited encoding mapped both requests to
    // "api:user:1:abc" and replayed the first response for the second.
    response = await request("user", "1:abc");
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("idempotent-replayed"), null);
    assert.deepEqual(await response.json(), { calls: 2 });

    response = await request("user:1", "abc");
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("idempotent-replayed"), "true");
    assert.deepEqual(await response.json(), { calls: 1 });
  });

  const keys = [];
  const recording = createServer();
  recording.use(
    idempotency({
      namespace: "api",
      scope: () => "user:1",
      store: {
        begin(key) {
          keys.push(key);
          return { kind: "acquired" };
        },
        complete() {},
        abort() {},
      },
    }),
  );
  recording.post("/items", {
    body: z.any(),
    handler: () => json({ ok: true }),
  });
  await withServer(recording, async (base) => {
    const response = await fetch(`${base}/items`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "idempotency-key": "abc",
      },
      body: "{}",
    });
    assert.equal(response.status, 200);
  });
  // Same digest as the Rust idempotency store-key encoding.
  assert.deepEqual(keys, [
    "v2:1aafcb7dc33470a2c779821899087e1e45af9edde6d66067a8d7452e9896b9f7",
  ]);
});

test("idempotency middleware aborts failures, cookies, streaming responses, and store errors", { timeout: 15_000 }, async () => {
  let failureCalls = 0;
  let cookieCalls = 0;
  let streamingCalls = 0;
  const server = createServer();
  server.use(idempotency());
  server.post("/fail", {
    body: z.any(),
    handler: () => {
      failureCalls += 1;
      throw new Error("boom");
    },
  });
  server.post("/cookie", {
    body: z.any(),
    handler: () => {
      cookieCalls += 1;
      return withHeaders(json({ cookieCalls }), {
        "set-cookie": "a=1; Path=/",
      });
    },
  });
  server.post("/stream", {
    body: z.any(),
    handler: () => {
      streamingCalls += 1;
      return stream(
        (async function* () {
          yield "x";
        })(),
      );
    },
  });
  await withServer(server, async (base) => {
    const post = (path, key) =>
      fetch(`${base}${path}`, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "idempotency-key": key,
        },
        body: "{}",
      });

    let response = await post("/fail", "fail-1");
    assert.equal(response.status, 500);
    response = await post("/fail", "fail-1");
    assert.equal(response.status, 500);
    assert.equal(failureCalls, 2);

    response = await post("/cookie", "cookie-1");
    assert.equal(response.status, 200);
    response = await post("/cookie", "cookie-1");
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("idempotent-replayed"), null);
    assert.equal(cookieCalls, 2);

    response = await post("/stream", "stream-1");
    assert.equal(response.status, 500);
    assert.equal(
      (await response.json()).detail,
      "idempotent responses must be complete buffered bodies",
    );
    response = await post("/stream", "stream-1");
    assert.equal(response.status, 500);
    assert.equal(streamingCalls, 2);
  });

  let limitCalls = 0;
  const limited = createServer();
  limited.use(idempotency({ maxResponseBytes: 4 }));
  limited.post("/big", {
    body: z.any(),
    handler: () => {
      limitCalls += 1;
      return json({ calls: limitCalls });
    },
  });
  await withServer(limited, async (base) => {
    const post = () =>
      fetch(`${base}/big`, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "idempotency-key": "big-1",
        },
        body: "{}",
      });
    let response = await post();
    assert.equal(response.status, 500);
    assert.equal(
      (await response.json()).detail,
      "idempotent response exceeds the configured response limit",
    );
    response = await post();
    assert.equal(response.status, 500);
    assert.equal(limitCalls, 2);
  });

  const unavailable = createServer();
  unavailable.use(
    idempotency({
      store: {
        begin() {
          throw new Error("store down");
        },
        complete() {},
        abort() {},
      },
    }),
  );
  unavailable.post("/store", {
    body: z.any(),
    handler: () => json({ ok: true }),
  });
  await withServer(unavailable, async (base) => {
    const response = await fetch(`${base}/store`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "idempotency-key": "store-1",
      },
      body: "{}",
    });
    assert.equal(response.status, 503);
    assert.equal(
      (await response.json()).detail,
      "the idempotency store is unavailable",
    );
  });
});

test("idempotency aborts when session finalization would set a cookie", { timeout: 15_000 }, async () => {
  let calls = 0;
  const server = createServer({
    sessions: { key: Buffer.alloc(64, 5), secure: false },
  });
  server.use(idempotency());
  server.post("/session", {
    body: z.any(),
    handler: (ctx) => {
      calls += 1;
      ctx.session.set("visits", calls);
      return json({ calls });
    },
  });
  await withServer(server, async (base) => {
    const request = () =>
      fetch(`${base}/session`, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "idempotency-key": "session-1",
        },
        body: "{}",
      });
    let response = await request();
    assert.equal(response.status, 200);
    assert.ok(response.headers.get("set-cookie"));
    assert.deepEqual(await response.json(), { calls: 1 });
    response = await request();
    assert.equal(response.headers.get("idempotent-replayed"), null);
    assert.deepEqual(await response.json(), { calls: 2 });
  });
});

test("response cache skips responses whose session would set a cookie", { timeout: 15_000 }, async () => {
  let calls = 0;
  const server = createServer({
    sessions: { key: Buffer.alloc(64, 6), secure: false },
  });
  server.use(responseCache({ ttlMs: 5_000 }));
  server.get("/session", (ctx) => {
    calls += 1;
    ctx.session.set("visits", calls);
    return json({ calls });
  });
  await withServer(server, async (base) => {
    let response = await fetch(`${base}/session`);
    assert.ok(response.headers.get("set-cookie"));
    assert.deepEqual(await response.json(), { calls: 1 });
    response = await fetch(`${base}/session`);
    assert.deepEqual(await response.json(), { calls: 2 });
  });
});

test("test clients and servers drive request builders over HTTP", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/json", () => json({ ok: true }));
  server.get("/cookies", () =>
    withHeaders(json({ ok: true }), {
      "set-cookie": ["a=1; Path=/", "b=2; Path=/"],
    }),
  );
  server.post("/echo", (ctx) =>
    json({ body: ctx.body, header: ctx.headers["x-test"] }),
  );

  const client = server.testClient();
  assert.equal(client.baseUrl, undefined);
  try {
    let response = await client.get("/json").send();
    assert.equal(response.status, 200);
    assert.equal(response.statusCode, 200);
    assert.equal(response.header("Content-Type"), "application/json");
    assert.deepEqual(response.json(), { ok: true });
    assert.equal(response.text(), '{"ok":true}');
    assert.match(client.baseUrl, /^http:\/\/127\.0\.0\.1:\d+$/);
    assert.equal(client.info.transport, "http");

    response = await client
      .post("/echo")
      .header("x-test", "yes")
      .json({ value: 1 })
      .send();
    assert.deepEqual(response.json(), {
      body: { value: 1 },
      header: "yes",
    });

    response = await client.get("/cookies").send();
    assert.equal(response.header("set-cookie"), "a=1; Path=/");
    assert.deepEqual(response.headerValues("set-cookie"), [
      "a=1; Path=/",
      "b=2; Path=/",
    ]);
  } finally {
    await client.close();
  }

  const secondServer = createServer();
  secondServer.get("/json", () => json({ ok: true }));
  const testServer = await TestServer.start(secondServer);
  try {
    assert.equal(testServer.transport, "http");
    assert.ok(testServer.port > 0);
    assert.equal(
      testServer.baseUrl,
      `http://${testServer.address}`,
    );
    const response = await testServer.get("/json").send();
    assert.deepEqual(response.json(), { ok: true });
  } finally {
    await testServer.shutdown();
  }
});

test("test clients support TLS, h2c, and secure HTTP/2 servers", { timeout: 20_000 }, async () => {
  for (const [expected, options] of [
    ["https", { https: TLS_OPTIONS }],
    ["h2c", { http2: true }],
    ["http2", { https: TLS_OPTIONS, http2: true }],
  ]) {
    const server = createServer(options);
    server.get("/json", () => json({ transport: expected }));
    server.post("/echo", (ctx) => json({ body: ctx.body }));
    const client = server.testClient();
    try {
      let response = await client.get("/json").send();
      assert.equal(response.status, 200);
      assert.deepEqual(response.json(), { transport: expected });
      assert.equal(client.info.transport, expected);
      response = await client
        .post("/echo")
        .json({ value: 2 })
        .send();
      assert.equal(response.status, 200);
      assert.deepEqual(response.json(), { body: { value: 2 } });
    } finally {
      await client.close();
    }
  }
});

test("route contracts export deterministic v1 and v2 manifests", { timeout: 15_000 }, async () => {
  const server = createServer();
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
            constraints: [
              { kind: "minimum", value: 1 },
              { kind: "maximum", value: 10 },
            ],
          },
        ],
        query: [
          {
            name: "q",
            optional: true,
            schema: { kind: "string" },
            constraints: [
              { kind: "min_length", value: 2 },
              { kind: "max_length", value: 5 },
            ],
          },
          {
            name: "mode",
            optional: true,
            schema: { kind: "enum", values: ["fast", "slow"] },
            constraints: [{ kind: "in", values: ["fast", "slow"] }],
          },
          {
            name: "tags",
            optional: true,
            repeated: true,
            schema: { kind: "array", items: { kind: "string" } },
          },
        ],
        headers: [
          {
            name: "x-request-id",
            schema: { kind: "string" },
            constraints: [{ kind: "min_length", value: 2 }],
          },
        ],
        cookies: [
          {
            name: "sid",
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
            {
              name: "roles",
              schema: {
                kind: "array",
                items: { kind: "enum", values: ["Admin", "Member"] },
              },
            },
            { name: "id", schema: { kind: "integer", format: "uint32" } },
            {
              name: "email",
              optional: true,
              schema: { kind: "nullable", schema: { kind: "string" } },
            },
          ],
        },
      },
    },
    handler: (ctx) => json({ id: ctx.params.id }),
  });
  server.post("/things", {
    contract: {
      operationId: "createThing",
      tags: ["things"],
      input: {
        body: {
          name: "draft",
          schema: {
            kind: "object",
            fields: [
              { name: "name", schema: { kind: "string" } },
              { name: "email", optional: true, schema: { kind: "string" } },
            ],
          },
        },
      },
      response: { status: 201, body: { kind: "string" } },
    },
    handler: () => json({ ok: true }),
  });
  server.get("/auto/{id}", {
    contract: {
      input: {
        path: [{ name: "id", schema: { kind: "string" } }],
      },
      response: { status: 204 },
    },
    handler: () => empty(204),
  });

  const v1 = server.contractManifest();
  assert.equal(v1.version, 1);
  assert.deepEqual(
    v1.routes.map((route) => [route.method, route.path, route.operationId]),
    [
      ["GET", "/auto/{id}", "getAutoById"],
      ["POST", "/things", "createThing"],
      ["GET", "/things/{id}", "getThing"],
    ],
  );
  const getRoute = v1.routes.find((route) => route.path === "/things/{id}");
  assert.equal(Object.hasOwn(getRoute, "summary"), false);
  assert.equal(Object.hasOwn(getRoute.input, "headers"), false);
  assert.equal(Object.hasOwn(getRoute.input, "cookies"), false);
  assert.deepEqual(
    getRoute.input.query.map((field) => field.name),
    ["mode", "q", "tags"],
  );
  assert.equal(getRoute.input.query.some((field) => "constraints" in field), false);
  const tagsField = getRoute.input.query.find((field) => field.name === "tags");
  assert.equal(tagsField.repeated, true);
  assert.deepEqual(tagsField.schema, { kind: "string" });
  const getPath = getRoute.input.path[0];
  assert.deepEqual(getPath, {
    name: "id",
    optional: false,
    repeated: false,
    schema: { kind: "integer", format: "uint32" },
  });
  assert.deepEqual(getRoute.response.body.fields.map((field) => field.name), [
    "email",
    "id",
    "roles",
  ]);
  const createRoute = v1.routes.find((route) => route.path === "/things");
  assert.equal(createRoute.input.body.name, "draft");
  assert.equal(Object.hasOwn(createRoute.input.body, "format"), false);
  assert.deepEqual(createRoute.input.body.schema.fields.map((field) => field.name), [
    "email",
    "name",
  ]);
  assert.equal(createRoute.response.status, 201);

  const v2 = server.contractManifestV2();
  assert.equal(v2.version, 2);
  const getV2 = v2.routes.find((route) => route.path === "/things/{id}");
  assert.equal(getV2.summary, "Get one thing");
  assert.equal(getV2.description, "Returns a thing.");
  assert.deepEqual(getV2.tags, ["things", "read"]);
  assert.deepEqual(getV2.input.path[0].constraints, [
    { kind: "minimum", value: 1 },
    { kind: "maximum", value: 10 },
  ]);
  assert.deepEqual(getV2.input.headers.map((field) => field.name), [
    "x-request-id",
  ]);
  assert.deepEqual(getV2.input.cookies.map((field) => field.name), ["sid"]);
  assert.deepEqual(getV2.input.query.find((field) => field.name === "q").constraints, [
    { kind: "min_length", value: 2 },
    { kind: "max_length", value: 5 },
  ]);
  assert.equal(v2.routes.find((route) => route.path === "/auto/{id}").summary, null);
  assert.deepEqual(v2.routes.find((route) => route.path === "/things").input.body.format, "json");

  assert.deepEqual(server.routeMetadata().map((metadata) => metadata.path), [
    "/things/{id}",
    "/things",
    "/auto/{id}",
  ]);
  const metadata = server.routeMetadata().find(
    (entry) => entry.path === "/things/{id}",
  );
  assert.equal(metadata.name, "get_thing");
  assert.equal(metadata.operationId, "getThing");
  assert.deepEqual(metadata.tags, ["things", "read"]);

  const json = server.contractManifestV2Json();
  assert.ok(json.endsWith("\n"));
  assert.deepEqual(JSON.parse(json), v2);
  assert.equal(server.contractManifestJson(), server.contractManifestJson());
  assert.equal(server.contractManifestV2Json(), server.contractManifestV2Json());
  assert.equal(server.contractManifestV3Json(), server.contractManifestV3Json());
});

test("route contracts export v3 files and reject invalid manifest shapes", { timeout: 15_000 }, async () => {
  const upload = createServer();
  upload.post("/upload", {
    contract: {
      operationId: "uploadFile",
      input: {
        body: {
          name: "form",
          format: "multipart",
          schema: {
            kind: "object",
            fields: [
              { name: "caption", optional: true, schema: { kind: "string" } },
            ],
          },
        },
        files: [
          { name: "file" },
          { name: "preview", optional: true, repeated: true },
        ],
      },
      response: { status: 201, body: { kind: "string" } },
    },
    handler: () => json({ ok: true }),
  });
  const v3 = upload.contractManifestV3();
  assert.equal(v3.version, 3);
  const route = v3.routes[0];
  assert.equal(route.input.body.format, "multipart");
  assert.deepEqual(route.input.files.map((field) => field.name), [
    "file",
    "preview",
  ]);
  assert.deepEqual(route.input.files[0], {
    name: "file",
    optional: false,
    repeated: false,
    schema: { kind: "file" },
    constraints: [],
  });
  assert.throws(() => upload.contractManifestV2(), ContractError);
  assert.throws(() => upload.contractManifest(), ContractError);
  assert.throws(
    () => upload.contractManifestV2(),
    /multipart file fields require manifest version 3/,
  );

  const noFiles = createServer();
  noFiles.post("/form", {
    contract: {
      input: {
        body: {
          format: "urlencoded",
          schema: {
            kind: "object",
            fields: [
              { name: "name", schema: { kind: "string" } },
            ],
          },
        },
      },
      response: { status: 200 },
    },
    handler: () => json({ ok: true }),
  });
  const noFilesV3 = noFiles.contractManifestV3();
  assert.deepEqual(noFilesV3.routes[0].input.files, []);
  assert.equal(noFilesV3.routes[0].input.body.format, "urlencoded");

  const duplicate = createServer();
  duplicate.get("/one", {
    contract: {
      operationId: "sameOp",
      response: { status: 204 },
    },
    handler: () => empty(204),
  });
  duplicate.get("/two", {
    contract: {
      operationId: "sameOp",
      response: { status: 204 },
    },
    handler: () => empty(204),
  });
  assert.throws(
    () => duplicate.contractManifest(),
    /duplicate operation id/,
  );

  const getBody = createServer();
  getBody.get("/with-body", {
    contract: {
      input: { body: { schema: { kind: "string" } } },
      response: { status: 200 },
    },
    handler: () => json({ ok: true }),
  });
  assert.throws(
    () => getBody.contractManifest(),
    /GET routes with a JSON body are not supported/,
  );

  const badStatus = createServer();
  badStatus.get("/created", {
    contract: { response: { status: 300 } },
    handler: () => json({ ok: true }),
  });
  assert.throws(
    () => badStatus.contractManifest(),
    /success status 300 is not a 2xx status/,
  );

  const invalidOp = createServer();
  assert.throws(
    () =>
      invalidOp.get("/bad", {
        contract: {
          operationId: "not-valid",
          response: { status: 204 },
        },
        handler: () => empty(204),
      }),
    /operation id/,
  );
  const badPath = createServer();
  assert.throws(
    () =>
      badPath.get("/things/{id}", {
        contract: {
          input: { path: [] },
          response: { status: 204 },
        },
        handler: () => empty(204),
      }),
    /path fields do not match route parameters/,
  );
});


test("route contracts support structured body formats and reject generated manifests", { timeout: 15_000 }, async () => {
  const server = createServer();
  for (const [path, format, mediaType] of [
    ["/xml", "xml", "application/xml"],
    ["/yaml", "yaml", "application/yaml"],
    ["/msgpack", "messagepack", "application/msgpack"],
  ]) {
    server.post(path, {
      contract: {
        operationId: `echo${format}`,
        input: {
          body: {
            format,
            schema: {
              kind: "object",
              fields: [
                { name: "name", schema: { kind: "string" } },
              ],
            },
          },
        },
        response: {
          status: 200,
          body: {
            kind: "object",
            fields: [
              { name: "name", schema: { kind: "string" } },
            ],
          },
          mediaType,
        },
      },
      handler: () => json({ ok: true }),
    });
  }
  const openapi = server.openapi().document;
  for (const [path, mediaType] of [
    ["/xml", "application/xml"],
    ["/yaml", "application/yaml"],
    ["/msgpack", "application/msgpack"],
  ]) {
    const operation = openapi.paths[path].post;
    assert.equal(
      typeof operation.requestBody.content[mediaType],
      "object",
    );
    assert.equal(
      typeof operation.responses["200"].content[mediaType],
      "object",
    );
  }
  for (const method of [
    "contractManifest",
    "contractManifestV2",
    "contractManifestV3",
  ]) {
    assert.throws(
      () => server[method](),
      /not supported by generated clients/,
    );
  }

  const bodyOnly = createServer();
  bodyOnly.post("/xml", {
    contract: {
      input: {
        body: { format: "xml", schema: { kind: "string" } },
      },
      response: { status: 200 },
    },
    handler: () => json({ ok: true }),
  });
  for (const method of [
    "contractManifest",
    "contractManifestV2",
    "contractManifestV3",
  ]) {
    assert.throws(
      () => bodyOnly[method](),
      /request body format .* is not supported by generated clients/,
    );
  }

  const invalid = createServer();
  assert.throws(
    () =>
      invalid.post("/bad", {
        contract: {
          input: {
            body: {
              format: "protobuf",
              schema: { kind: "string" },
            },
          },
          response: { status: 200 },
        },
        handler: () => json({ ok: true }),
      }),
    /must be json, urlencoded, multipart, xml, yaml, or messagepack/,
  );
});


test("route contracts accept raw and Standard JSON Schema documents", { timeout: 15_000 }, async () => {
  const rawBody = {
    $schema: "https://json-schema.org/draft/2020-12/schema",
    type: "object",
    properties: {
      item: { $ref: "#/$defs/Item" },
      tags: { type: "array", items: { type: "string" } },
    },
    required: ["item"],
    $defs: {
      Item: {
        type: "object",
        properties: { name: { type: "string", minLength: 1 } },
        required: ["name"],
      },
    },
  };
  const rawResponse = {
    type: "object",
    properties: { ok: { type: "boolean" } },
    required: ["ok"],
  };
  const standardSchema = z.object({
    name: z.string().min(1),
    count: z.number().int().min(0).max(100),
  });
  const standardDocument = standardJsonSchema(standardSchema);

  const server = createServer();
  server.post("/raw", {
    contract: {
      operationId: "rawContract",
      input: {
        query: [
          {
            name: "id",
            schema: { type: "integer", format: "uint32" },
          },
        ],
        body: { schema: rawBody },
      },
      response: { status: 200, body: rawResponse },
    },
    handler: () => json({ ok: true }),
  });
  server.post("/standard", {
    contract: {
      operationId: "standardContract",
      input: { body: { schema: standardDocument } },
      response: { status: 200 },
    },
    handler: () => json({ ok: true }),
  });

  const openapi = server.openapi().document;
  const rawOpenApi = openapi.paths["/raw"].post;
  assert.deepEqual(
    rawOpenApi.requestBody.content["application/json"].schema,
    rawBody,
  );
  assert.deepEqual(
    rawOpenApi.responses["200"].content["application/json"].schema,
    rawResponse,
  );
  assert.deepEqual(rawOpenApi.parameters[0].schema, {
    type: "integer",
    format: "uint32",
  });
  assert.deepEqual(
    openapi.paths["/standard"].post.requestBody.content["application/json"].schema,
    standardDocument,
  );

  const manifest = server.contractManifestV2();
  const rawRoute = manifest.routes.find((route) => route.path === "/raw");
  assert.deepEqual(rawRoute.input.body.schema, {
    kind: "object",
    fields: [
      {
        name: "item",
        optional: false,
        schema: {
          kind: "object",
          fields: [
            { name: "name", optional: false, schema: { kind: "string" } },
          ],
        },
      },
      {
        name: "tags",
        optional: true,
        schema: { kind: "array", items: { kind: "string" } },
      },
    ],
  });
  assert.deepEqual(rawRoute.input.query[0].schema, {
    kind: "integer",
    format: "uint32",
  });
  assert.deepEqual(rawRoute.response.body, {
    kind: "object",
    fields: [{ name: "ok", optional: false, schema: { kind: "boolean" } }],
  });

  const standardRoute = manifest.routes.find(
    (route) => route.path === "/standard",
  );
  assert.deepEqual(standardRoute.input.body.schema, {
    kind: "object",
    fields: [
      {
        name: "count",
        optional: false,
        schema: { kind: "integer", format: "uint32" },
      },
      { name: "name", optional: false, schema: { kind: "string" } },
    ],
  });

  const unboundedStandard = createServer();
  assert.throws(
    () =>
      unboundedStandard.post("/unbounded", {
        contract: {
          input: {
            body: {
              schema: standardJsonSchema(
                z.object({ count: z.number().int() }),
              ),
            },
          },
          response: { status: 200 },
        },
        handler: () => json({ ok: true }),
      }),
    /bounded 32-bit minimum\/maximum/,
  );

  const invalid = createServer();
  assert.throws(
    () =>
      invalid.post("/bad", {
        contract: {
          input: { body: { schema: { type: "integer" } } },
          response: { status: 200 },
        },
        handler: () => json({ ok: true }),
      }),
    /integer schemas must declare a 32-bit or smaller format/,
  );
  assert.throws(
    () => standardJsonSchema({ type: "string" }),
    /Standard JSON Schema v1/,
  );
});

test("route contracts generate OpenAPI 3.1 with parameters, bodies, and security", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/things/{id}", {
    contract: {
      operationId: "getThing",
      summary: "Get one thing",
      description: "Returns a thing.",
      tags: ["things", "read"],
      security: [{ bearerAuth: [] }, { apiKeyAuth: [] }],
      input: {
        path: [
          {
            name: "id",
            schema: { kind: "integer", format: "uint32" },
            constraints: [
              { kind: "minimum", value: 1 },
              { kind: "maximum", value: 10 },
            ],
          },
        ],
        query: [
          {
            name: "q",
            optional: true,
            schema: { kind: "string" },
            constraints: [
              { kind: "min_length", value: 2 },
              { kind: "max_length", value: 5 },
            ],
          },
          {
            name: "mode",
            optional: true,
            schema: { kind: "enum", values: ["fast", "slow"] },
            constraints: [{ kind: "in", values: ["fast", "slow"] }],
          },
          {
            name: "tags",
            optional: true,
            repeated: true,
            schema: { kind: "array", items: { kind: "string" } },
            constraints: [
              { kind: "min_length", value: 1 },
              { kind: "max_length", value: 4 },
            ],
          },
        ],
        headers: [
          {
            name: "x-request-id",
            schema: { kind: "string" },
            constraints: [{ kind: "min_length", value: 2 }],
          },
        ],
        cookies: [
          {
            name: "sid",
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
    handler: (ctx) => json({ id: Number(ctx.params.id) }),
  });
  server.post("/things", {
    contract: {
      operationId: "createThing",
      tags: ["things"],
      input: {
        body: {
          name: "draft",
          format: "json",
          schema: {
            kind: "object",
            fields: [
              { name: "name", schema: { kind: "string" } },
              { name: "email", optional: true, schema: { kind: "string" } },
            ],
          },
        },
      },
      response: {
        status: 201,
        body: {
          kind: "object",
          fields: [
            { name: "id", schema: { kind: "integer", format: "uint32" } },
          ],
        },
      },
    },
    handler: () => json({ id: 1 }, { status: 201 }),
  });
  server.post("/upload", {
    contract: {
      operationId: "uploadFile",
      tags: ["upload"],
      input: {
        body: {
          name: "form",
          format: "multipart",
          schema: {
            kind: "object",
            fields: [
              { name: "caption", optional: true, schema: { kind: "string" } },
            ],
          },
        },
        files: [
          { name: "file" },
          { name: "preview", optional: true, repeated: true },
        ],
      },
      response: { status: 201, body: { kind: "string" } },
    },
    handler: () => text("ok", { status: 201 }),
  });

  const info = new OpenApiInfo("Things API", "2.0.0")
    .description("Test API")
    .securityScheme("bearerAuth", OpenApiSecurityScheme.bearer())
    .securityScheme(
      "apiKeyAuth",
      OpenApiSecurityScheme.apiKey("x-api-key", "header"),
    );
  const api = server.openapi(info);
  const doc = api.document;
  assert.equal(doc.openapi, "3.1.0");
  assert.deepEqual(doc.info, {
    title: "Things API",
    version: "2.0.0",
    description: "Test API",
  });
  assert.deepEqual(doc.tags, [
    { name: "read" },
    { name: "things" },
    { name: "upload" },
  ]);

  const get = doc.paths["/things/{id}"].get;
  assert.equal(get.operationId, "getThing");
  assert.equal(get.summary, "Get one thing");
  assert.equal(get.description, "Returns a thing.");
  assert.deepEqual(get.tags, ["things", "read"]);
  assert.deepEqual(get.security, [
    { bearerAuth: [] },
    { apiKeyAuth: [] },
  ]);
  assert.equal(get.parameters.length, 6);
  const parameter = (name, location) =>
    get.parameters.find(
      (entry) => entry.name === name && entry.in === location,
    );
  const id = parameter("id", "path");
  assert.equal(id.required, true);
  assert.deepEqual(id.schema, {
    type: "integer",
    format: "uint32",
    minimum: 1,
    maximum: 10,
  });
  const q = parameter("q", "query");
  assert.equal(q.required, false);
  assert.equal(q.schema.minLength, 2);
  assert.equal(q.schema.maxLength, 5);
  const mode = parameter("mode", "query");
  assert.deepEqual(mode.schema.enum, ["fast", "slow", null]);
  assert.deepEqual(parameter("tags", "query").schema, {
    type: "array",
    items: { type: "string" },
    minItems: 1,
    maxItems: 4,
  });
  assert.equal(parameter("x-request-id", "header").schema.minLength, 2);
  assert.equal(parameter("sid", "cookie").schema.minLength, 2);
  assert.equal(
    get.responses["200"].content["application/json"].schema.type,
    "object",
  );
  assert.deepEqual(get.responses["400"].content["application/problem+json"].schema, {
    $ref: "#/components/schemas/ProblemDetails",
  });
  assert.equal(get.responses.default.description, "Error response");

  const post = doc.paths["/things"].post;
  assert.equal(post.requestBody.required, true);
  assert.equal(
    post.requestBody.content["application/json"].schema.type,
    "object",
  );
  assert.deepEqual(
    post.requestBody.content["application/json"].schema.required,
    ["name"],
  );
  assert.equal(
    post.responses["201"].content["application/json"].schema.type,
    "object",
  );

  const upload = doc.paths["/upload"].post;
  const uploadSchema =
    upload.requestBody.content["multipart/form-data"].schema;
  assert.equal(uploadSchema.allOf.length, 2);
  assert.deepEqual(uploadSchema.allOf[1].properties, {
    file: { type: "string", format: "binary" },
    preview: {
      type: "array",
      items: { type: "string", format: "binary" },
    },
  });
  assert.deepEqual(uploadSchema.allOf[1].required, ["file"]);
  assert.deepEqual(doc.components.securitySchemes, {
    bearerAuth: { type: "http", scheme: "bearer" },
    apiKeyAuth: { type: "apiKey", in: "header", name: "x-api-key" },
  });
  assert.equal(
    doc.components.schemas.ProblemDetails.properties.errors.items.$ref,
    "#/components/schemas/ValidationIssue",
  );
  assert.ok(api.toJsonPretty().endsWith("\n"));
  assert.equal(api.toJsonPretty(), server.openapiJson(info));
  assert.equal(api.json, server.openapiJson(info));
  assert.equal(api.json.includes("$defs"), false);

  server.get("/openapi.json", api.handler());
  const client = server.testClient();
  try {
    const response = await client.get("/openapi.json").send();
    assert.equal(response.status, 200);
    assert.equal(response.header("content-type"), "application/json");
    assert.deepEqual(response.json(), doc);
  } finally {
    await client.close();
  }

  const defaultServer = createServer();
  assert.deepEqual(defaultServer.openapi().document.info, {
    title: "Keldstone API",
    version: "1.0.0",
  });
});

test("OpenAPI generation rejects invalid security and document shapes", { timeout: 15_000 }, async () => {
  const unknown = createServer();
  unknown.get("/secret", {
    contract: {
      security: [{ missing: [] }],
      response: { status: 204 },
    },
    handler: () => empty(204),
  });
  assert.throws(
    () => unknown.openapi(),
    /unknown security scheme `missing`/,
  );

  const empty = createServer();
  empty.get("/secret", {
    contract: {
      security: [{}],
      response: { status: 204 },
    },
    handler: () => empty(204),
  });
  assert.throws(
    () => empty.openapi(),
    /must name at least one scheme/,
  );

  const duplicateScheme = createServer();
  duplicateScheme.get("/ok", {
    contract: { response: { status: 204 } },
    handler: () => empty(204),
  });
  const duplicateInfo = new OpenApiInfo()
    .securityScheme("jwt", OpenApiSecurityScheme.bearer())
    .securityScheme("jwt", OpenApiSecurityScheme.basic());
  assert.throws(
    () => duplicateScheme.openapi(duplicateInfo),
    /duplicate OpenAPI security scheme `jwt`/,
  );

  const duplicateOperation = createServer();
  duplicateOperation.get("/one", {
    contract: { operationId: "sameOp", response: { status: 204 } },
    handler: () => empty(204),
  });
  duplicateOperation.get("/two", {
    contract: { operationId: "sameOp", response: { status: 204 } },
    handler: () => empty(204),
  });
  assert.throws(
    () => duplicateOperation.openapi(),
    /duplicate operation id/,
  );

  const filesWithoutMultipart = createServer();
  filesWithoutMultipart.post("/upload", {
    contract: {
      input: {
        body: { format: "json", schema: { kind: "object", fields: [] } },
        files: [{ name: "file" }],
      },
      response: { status: 201 },
    },
    handler: () => empty(201),
  });
  assert.throws(
    () => filesWithoutMultipart.openapi(),
    /multipart file fields require a multipart body/,
  );
});

test("OpenAPI docs viewer serves a self-contained page and upstream presets", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/ping", {
    contract: {
      operationId: "ping",
      summary: "Ping",
      input: { query: [{ name: "q", schema: { kind: "string" }, optional: true }] },
      response: { status: 200, body: { kind: "string" } },
    },
    handler: () => text("pong"),
  });
  const api = server.openapi();
  server.get("/openapi.json", api.handler());
  server.get("/docs", new OpenApiDocs("/openapi.json").handler());

  const client = server.testClient();
  try {
    const docs = await client.get("/docs").send();
    assert.equal(docs.status, 200);
    assert.equal(docs.header("content-type"), "text/html; charset=utf-8");
    const html = docs.text();
    assert.ok(html.includes('const specUrl = "/openapi.json";'));
    assert.ok(html.includes("fetch(specUrl)"));
    assert.ok(html.includes("Parameters ("));
    assert.ok(html.includes("Responses"));
    const spec = await client.get("/openapi.json").send();
    assert.equal(spec.status, 200);
    assert.deepEqual(spec.json(), api.document);
  } finally {
    await client.close();
  }

  const scalar = OpenApiDocs.scalar("/spec.json").html();
  assert.ok(scalar.includes('id="api-reference" data-url="/spec.json"'));
  assert.ok(scalar.includes(`src="${SCALAR_SCRIPT_URL}"`));

  const redoc = OpenApiDocs.redoc("/spec.json").html();
  assert.ok(redoc.includes('<redoc spec-url="/spec.json"></redoc>'));
  assert.ok(redoc.includes(`src="${REDOC_SCRIPT_URL}"`));

  const swagger = OpenApiDocs.swaggerUi("/spec.json").html();
  assert.ok(swagger.includes(`href="${SWAGGER_UI_CSS_URL}"`));
  assert.ok(swagger.includes(`src="${SWAGGER_UI_SCRIPT_URL}"`));
  assert.ok(swagger.includes('url: "/spec.json"'));

  const custom = OpenApiDocs.swaggerUiWithAssets(
    "/spec.json",
    "https://assets.example/swagger.css",
    "https://assets.example/swagger.js",
  )
    .scriptIntegrity("sha384-script")
    .styleIntegrity("sha384-style")
    .nonce("abc123")
    .html();
  assert.ok(
    custom.includes(
      'href="https://assets.example/swagger.css" integrity="sha384-style" crossorigin="anonymous"',
    ),
  );
  assert.ok(
    custom.includes(
      'src="https://assets.example/swagger.js" integrity="sha384-script" crossorigin="anonymous" nonce="abc123"',
    ),
  );
  assert.ok(custom.includes('<script nonce="abc123">window.ui = SwaggerUIBundle'));

  const scalarCustom = OpenApiDocs.scalarWithScript(
    "/spec.json",
    "https://assets.example/scalar.js",
  )
    .scriptIntegrity("sha384-scalar")
    .nonce("n1")
    .html();
  assert.ok(
    scalarCustom.includes(
      'src="https://assets.example/scalar.js" integrity="sha384-scalar" crossorigin="anonymous" nonce="n1"',
    ),
  );
  assert.ok(
    scalarCustom.includes(
      'id="api-reference" data-url="/spec.json" nonce="n1"',
    ),
  );

  const customUi = new OpenApiDocs(
    "/spec.json",
    OpenApiUi.redocWithScript("https://assets.example/redoc.js"),
  ).html();
  assert.ok(customUi.includes('<redoc spec-url="/spec.json">'));
  assert.ok(customUi.includes('src="https://assets.example/redoc.js"'));

});

test("OpenAPI docs presets escape URLs for HTML and inline scripts", { timeout: 15_000 }, async () => {
  const url = '/spec.json?x="><script>';
  const scalar = OpenApiDocs.scalar(url).html();
  assert.ok(scalar.includes('data-url="/spec.json?x=&quot;&gt;&lt;script&gt;"'));
  assert.ok(scalar.includes('src="https://cdn.jsdelivr.net/npm/@scalar/api-reference"'));

  const selfContained = new OpenApiDocs(url).html();
  assert.ok(
    selfContained.includes(
      String.raw`const specUrl = "/spec.json?x=\">\u003cscript>";`,
    ),
  );

  const swagger = OpenApiDocs.swaggerUi(url).html();
  assert.ok(
    swagger.includes(
      String.raw`url: "/spec.json?x=\">\u003cscript>"`,
    ),
  );
});

test("native dispatchers run the shared TypeScript pipeline", { timeout: 15_000 }, async () => {
  const server = createServer({ requestId: true });
  server.use(async (ctx, next) => {
    const response = await next();
    return withHeaders(response, { "x-middleware": "yes" });
  });
  server.get("/users/{id}", (ctx) =>
    json({
      id: ctx.params.id,
      query: ctx.query,
      header: ctx.headers["x-test"],
      requestId: ctx.requestId,
      scheme: ctx.scheme,
    }),
  );
  server.post("/echo", {
    body: z.any(),
    handler: (ctx) => json({ body: ctx.body }),
  });
  server.get("/stream", () =>
    stream(
      (async function* () {
        yield "a";
        yield "b";
      })(),
    ),
  );
  const dispatch = server.createNativeDispatcher();
  try {
    let response = await dispatch({
      method: "GET",
      target: "/users/abc?x=1",
      headers: ["host", "example.test", "x-test", "value"],
      peer: "127.0.0.1",
    });
    assert.equal(response.status, 200);
    assert.deepEqual(JSON.parse(response.body.toString()), {
      id: "abc",
      query: { x: "1" },
      header: "value",
      requestId: response.headers[response.headers.indexOf("x-request-id") + 1],
      scheme: "http",
    });
    assert.equal(
      response.headers[response.headers.indexOf("x-middleware") + 1],
      "yes",
    );

    response = await dispatch({
      method: "POST",
      target: "/echo",
      headers: [
        "host",
        "example.test",
        "content-type",
        "application/json",
      ],
      body: Buffer.from('{"value":1}'),
    });
    assert.equal(response.status, 200);
    assert.deepEqual(JSON.parse(response.body.toString()), {
      body: { value: 1 },
    });
    assert.equal(
      response.headers[response.headers.indexOf("content-type") + 1],
      "application/json",
    );

    response = await dispatch({
      method: "GET",
      target: "/echo",
      headers: ["host", "example.test"],
    });
    assert.equal(response.status, 405);
    assert.equal(
      response.headers[response.headers.indexOf("allow") + 1],
      "OPTIONS, POST",
    );

    response = await dispatch({
      method: "GET",
      target: "/missing",
      headers: ["host", "example.test"],
    });
    assert.equal(response.status, 404);

    response = await dispatch({
      method: "GET",
      target: "/stream",
      headers: ["host", "example.test"],
    });
    assert.equal(response.status, 200);
    assert.equal(response.body.toString(), "ab");

    assert.throws(
      () => server.get("/late", () => "late"),
      /frozen after listen/,
    );
  } finally {
    await server.close();
  }
});

test("native streaming hooks pause and drain when their buffer is full", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/stream", () =>
    stream(
      (async function* () {
        yield "a";
        yield "b";
        yield "c";
      })(),
    ),
  );
  const writes = [];
  let ended = false;
  let attempts = 0;
  const dispatch = server.createNativeDispatcher({
    streaming: {
      writeChunk: (_id, chunk) => {
        attempts += 1;
        if (attempts < 3) {
          return 0;
        }
        writes.push(Buffer.from(chunk).toString("utf8"));
        return 1;
      },
      endStream: () => {
        ended = true;
      },
    },
  });
  try {
    const result = await dispatch({
      id: 7,
      method: "GET",
      target: "/stream",
      headers: ["host", "example.test"],
    });
    assert.equal(result.streaming, true);
    for (let attempt = 0; attempt < 50 && !ended; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 0));
    }
    assert.equal(ended, true);
    assert.equal(attempts >= 5, true);
    assert.equal(writes.join(""), "abc");
  } finally {
    await server.close();
  }
});


test("request and response trailers round-trip over HTTP/1.1", { timeout: 15_000 }, async () => {
  const server = createServer({ streamRequestBodies: true });
  server.raw("POST", "/trailers", (ctx) =>
    withTrailers(
      json({
        body: ctx.body?.toString("utf8"),
        requestTrailers: ctx.trailers,
      }),
      { "x-response-trailer": "done" },
    ),
  );
  server.get("/stream-trailers", () =>
    withTrailers(
      stream(
        (async function* () {
          yield "a";
          yield "b";
        })(),
      ),
      { "x-stream-trailer": "finished" },
    ),
  );
  server.raw(
    "POST",
    "/stream-request-trailers",
    async (ctx) => {
      const body = await ctx.bodyStream?.readToEnd();
      return withTrailers(
        json({
          body: body?.toString("utf8"),
          requestTrailers: ctx.trailers,
        }),
        { "x-response-trailer": "streamed-request-done" },
      );
    },
    { streamRequestBodies: true },
  );
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  try {
    const response = await new Promise((resolve, reject) => {
      const request = http.request(
        {
          host: "127.0.0.1",
          port: info.port,
          path: "/trailers",
          method: "POST",
          headers: { "content-type": "text/plain" },
        },
        (incoming) => {
          const chunks = [];
          incoming.on("data", (chunk) => chunks.push(chunk));
          incoming.on("end", () => {
            resolve({
              status: incoming.statusCode,
              headers: incoming.headers,
              trailers: incoming.trailers,
              body: Buffer.concat(chunks).toString("utf8"),
            });
          });
        },
      );
      request.on("error", reject);
      request.write("payload");
      request.addTrailers({ "x-request-trailer": "received" });
      request.end();
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers["content-length"], undefined);
    assert.equal(response.headers["transfer-encoding"], "chunked");
    assert.equal(response.trailers["x-response-trailer"], "done");
    assert.deepEqual(JSON.parse(response.body), {
      body: "payload",
      requestTrailers: { "x-request-trailer": "received" },
    });

    const streamed = await new Promise((resolve, reject) => {
      const request = http.get(
        {
          host: "127.0.0.1",
          port: info.port,
          path: "/stream-trailers",
        },
        (incoming) => {
          const chunks = [];
          incoming.on("data", (chunk) => chunks.push(chunk));
          incoming.on("end", () => {
            resolve({
              status: incoming.statusCode,
              trailers: incoming.trailers,
              body: Buffer.concat(chunks).toString("utf8"),
            });
          });
        },
      );
      request.on("error", reject);
    });
    assert.equal(streamed.status, 200);
    assert.equal(streamed.trailers["x-stream-trailer"], "finished");
    assert.equal(streamed.body, "ab");

    const streamedRequest = await new Promise((resolve, reject) => {
      const request = http.request(
        {
          host: "127.0.0.1",
          port: info.port,
          path: "/stream-request-trailers",
          method: "POST",
        },
        (incoming) => {
          const chunks = [];
          incoming.on("data", (chunk) => chunks.push(chunk));
          incoming.on("end", () => {
            resolve({
              status: incoming.statusCode,
              trailers: incoming.trailers,
              body: Buffer.concat(chunks).toString("utf8"),
            });
          });
        },
      );
      request.on("error", reject);
      request.write("streamed");
      request.addTrailers({ "x-stream-request-trailer": "yes" });
      request.end();
    });
    assert.equal(streamedRequest.status, 200);
    assert.equal(
      streamedRequest.trailers["x-response-trailer"],
      "streamed-request-done",
    );
    assert.deepEqual(JSON.parse(streamedRequest.body), {
      body: "streamed",
      requestTrailers: { "x-stream-request-trailer": "yes" },
    });
  } finally {
    await server.close();
  }
});

test("structured XML, YAML, and MessagePack bodies round-trip", { timeout: 15_000 }, async () => {
  const schema = z.object({ name: z.string(), count: z.number() });
  const server = createServer();
  server.post("/xml", {
    body: schema,
    handler: (ctx) => xml(ctx.body, { root: "Payload" }),
  });
  server.post("/yaml", {
    body: schema,
    handler: (ctx) => yaml(ctx.body),
  });
  server.post("/msgpack", {
    body: schema,
    handler: (ctx) => messagePack(ctx.body),
  });
  await withServer(server, async (base) => {
    let response = await fetch(`${base}/xml`, {
      method: "POST",
      headers: { "content-type": "application/xml; charset=utf-8" },
      body: "<Payload><name>Ada</name><count>2</count></Payload>",
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "application/xml");
    assert.match(await response.text(), /<Payload>[\s\S]*<name>Ada<\/name>/);

    response = await fetch(`${base}/yaml`, {
      method: "POST",
      headers: { "content-type": "application/yaml" },
      body: "name: Ada\ncount: 2\n",
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "application/yaml");
    assert.match(await response.text(), /name: Ada/);

    response = await fetch(`${base}/msgpack`, {
      method: "POST",
      headers: { "content-type": "application/msgpack" },
      body: encodeMessagePack({ name: "Ada", count: 2 }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "application/msgpack");
    assert.deepEqual(decodeMessagePack(await response.arrayBuffer()), {
      name: "Ada",
      count: 2,
    });

    response = await fetch(`${base}/xml`, {
      method: "POST",
      headers: { "content-type": "application/xml" },
      body: '<!DOCTYPE Payload [<!ENTITY x "boom">]><Payload><name>Ada</name><count>2</count></Payload>',
    });
    assert.equal(response.status, 400);
    let problem = await response.json();
    assert.equal(problem.errors[0].pointer, "#/body");
    assert.equal(problem.errors[0].code, "invalid_body");
    assert.match(problem.errors[0].message, /DTD/);

    response = await fetch(`${base}/yaml`, {
      method: "POST",
      headers: { "content-type": "text/yaml" },
      body: "name: [",
    });
    assert.equal(response.status, 400);
    problem = await response.json();
    assert.equal(problem.errors[0].code, "invalid_body");

    const encoded = encodeMessagePack({ name: "Ada", count: 2 });
    response = await fetch(`${base}/msgpack`, {
      method: "POST",
      headers: { "content-type": "application/x-msgpack" },
      body: Buffer.concat([Buffer.from(encoded), Buffer.from([0])]),
    });
    assert.equal(response.status, 400);
    problem = await response.json();
    assert.equal(problem.errors[0].code, "invalid_body");
  });
});

test("multipart uploads stream with chunked transfer encoding and incremental spooling", { timeout: 15_000 }, async () => {
  const server = createServer({
    multipartLimits: { memoryThresholdBytes: 4 },
  });
  server.post("/upload", {
    body: z.object({ note: z.string() }),
    handler: async (ctx) => {
      const entry = ctx.files.file;
      if (entry === undefined || Array.isArray(entry)) {
        throw new HttpError(400, "Bad Request", "one file is required");
      }
      const contents = await entry.readAll();
      return json({
        note: ctx.body.note,
        size: entry.size,
        spilled: entry.spilled,
        contents: contents.toString("utf8"),
      });
    },
  });
  await withServer(server, async (base) => {
    const { hostname, port } = new URL(base);
    const boundary = "----keldstone-streaming-multipart";
    const response = await new Promise((resolve, reject) => {
      const request = http.request(
        {
          host: hostname,
          port: Number(port),
          path: "/upload",
          method: "POST",
          headers: {
            "content-type": `multipart/form-data; boundary=${boundary}`,
          },
        },
        (incoming) => {
          const chunks = [];
          incoming.on("data", (chunk) => chunks.push(chunk));
          incoming.on("end", () => {
            resolve({
              status: incoming.statusCode,
              body: Buffer.concat(chunks).toString("utf8"),
            });
          });
        },
      );
      request.on("error", reject);
      request.write(
        `--${boundary}\r\nContent-Disposition: form-data; name="note"\r\n\r\nchunked\r\n`,
      );
      request.write(
        `--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="x.txt"\r\nContent-Type: text/plain\r\n\r\n`,
      );
      request.write("a".repeat(20));
      request.end(`\r\n--${boundary}--\r\n`);
    });
    assert.equal(response.status, 200);
    assert.deepEqual(JSON.parse(response.body), {
      note: "chunked",
      size: 20,
      spilled: true,
      contents: "a".repeat(20),
    });
  });
});


test("streaming raw and multipart requests decompress incrementally within bounds", { timeout: 15_000 }, async () => {
  const server = createServer({
    streamRequestBodies: true,
    multipartLimits: { memoryThresholdBytes: 4 },
    requestDecompression: { maxBodyBytes: 1024 },
  });
  server.raw(
    "POST",
    "/upload",
    async (ctx) => {
      assert.equal(ctx.body, undefined);
      assert.ok(ctx.bodyStream);
      let total = 0;
      for await (const chunk of ctx.bodyStream) {
        total += chunk.length;
      }
      return json({ total });
    },
    { streamRequestBodies: true },
  );
  server.post("/form", {
    body: z.object({ note: z.string() }),
    handler: async (ctx) => {
      const entry = ctx.files.file;
      const contents = await entry.readAll();
      return json({
        note: ctx.body.note,
        size: entry.size,
        spilled: entry.spilled,
        contents: contents.toString("utf8"),
      });
    },
  });
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  try {
    const encoded = zlib.gzipSync(Buffer.from("hello streamed body"));
    let response = await httpRequest({
      port: info.port,
      path: "/upload",
      method: "POST",
      headers: {
        "content-type": "text/plain",
        "content-encoding": "gzip",
        "content-length": String(encoded.length),
      },
      body: encoded,
    });
    assert.equal(response.status, 200);
    assert.deepEqual(JSON.parse(response.body.toString()), { total: 19 });

    response = await httpRequest({
      port: info.port,
      path: "/upload",
      method: "POST",
      headers: {
        "content-type": "text/plain",
        "content-encoding": "gzip",
      },
      body: Buffer.from("not gzip data"),
    });
    assert.equal(response.status, 400);
    assert.equal(
      (await JSON.parse(response.body.toString())).detail,
      "request body is not valid for its Content-Encoding",
    );

    response = await httpRequest({
      port: info.port,
      path: "/upload",
      method: "POST",
      headers: {
        "content-type": "text/plain",
        "content-encoding": "gzip",
      },
      body: zlib.gzipSync(Buffer.alloc(2048, 1)),
    });
    assert.equal(response.status, 413);
    assert.equal(
      (await JSON.parse(response.body.toString())).detail,
      "decoded request body exceeds the configured limit",
    );

    const boundary = "----keldstone-compressed-multipart";
    const multipart = Buffer.from(
      `--${boundary}\r\nContent-Disposition: form-data; name="note"\r\n\r\ncompressed\r\n` +
        `--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="x.txt"\r\nContent-Type: text/plain\r\n\r\n` +
        "compressed file\r\n" +
        `--${boundary}--\r\n`,
    );
    response = await httpRequest({
      port: info.port,
      path: "/form",
      method: "POST",
      headers: {
        "content-type": `multipart/form-data; boundary=${boundary}`,
        "content-encoding": "gzip",
      },
      body: zlib.gzipSync(multipart),
    });
    assert.equal(response.status, 200);
    assert.deepEqual(JSON.parse(response.body.toString()), {
      note: "compressed",
      size: 15,
      spilled: true,
      contents: "compressed file",
    });
  } finally {
    await server.close();
  }
});

test("OpenTelemetry adapters emit request metrics and keldstone.request spans", { timeout: 15_000 }, async () => {
  const counters = [];
  const histograms = [];
  const instrumentOptions = [];
  const meter = {
    createCounter(name, options) {
      instrumentOptions.push({ kind: "counter", name, options });
      return {
        add(value, attributes) {
          counters.push({ name, value, attributes });
        },
      };
    },
    createHistogram(name, options) {
      instrumentOptions.push({ kind: "histogram", name, options });
      return {
        record(value, attributes) {
          histograms.push({ name, value, attributes });
        },
      };
    },
  };
  const metrics = new Metrics({ openTelemetry: meter });
  const spans = [];
  const tracer = {
    startSpan(name, options) {
      const span = {
        name,
        options,
        ended: false,
        status: undefined,
        attributes: { ...options.attributes },
        setAttribute(key, value) {
          this.attributes[key] = value;
        },
        setStatus(status) {
          this.status = status;
        },
        end() {
          this.ended = true;
        },
      };
      spans.push(span);
      return span;
    },
  };
  metrics.record("GET", "/users/{id}", 200, 12.5);
  assert.deepEqual(counters, [
    {
      name: "http.server.request.count",
      value: 1,
      attributes: {
        "http.request.method": "GET",
        "http.route": "/users/{id}",
        "http.response.status_code": 200,
      },
    },
  ]);
  assert.deepEqual(histograms, [
    {
      name: "http.server.request.duration",
      value: 0.0125,
      attributes: {
        "http.request.method": "GET",
        "http.route": "/users/{id}",
        "http.response.status_code": 200,
      },
    },
  ]);
  assert.deepEqual(
    instrumentOptions.map((instrument) => [instrument.kind, instrument.name]),
    [
      ["counter", "http.server.request.count"],
      ["histogram", "http.server.request.duration"],
    ],
  );

  const server = createServer({
    metrics: new Metrics({ openTelemetry: meter }),
    tracing: openTelemetryTracing({ tracer }),
  });
  server.get("/users/{id}", (ctx) => json({ id: ctx.params.id }));
  await withServer(server, async (base) => {
    const response = await fetch(`${base}/users/42`);
    assert.equal(response.status, 200);
  });
  assert.equal(counters.length, 2);
  assert.equal(histograms.length, 2);
  assert.equal(spans.length, 1);
  assert.equal(spans[0].name, "keldstone.request");
  assert.equal(spans[0].ended, true);
  assert.equal(spans[0].attributes.method, "GET");
  assert.equal(spans[0].attributes.path, "/users/42");
  assert.equal(spans[0].attributes.status, 200);
  assert.equal(Math.round(spans[0].attributes.latency_ms * 1000) >= 0, true);
  assert.equal(spans[0].options.startTime instanceof Date, true);
});

test("Node-native TLS supports SNI, wildcard, mTLS, and certificate rotation", { timeout: 20_000 }, async () => {
  const sni = createServer({
    https: {
      ...TLS_OPTIONS,
      SNICallback: createSniCallback({
        defaultCertificate: TLS_OPTIONS,
        certificates: [
          { name: "api.example.test", ...SNI_TLS_OPTIONS },
          { name: "*.example.test", ...WILDCARD_TLS_OPTIONS },
        ],
      }),
    },
  });
  sni.get("/json", () => json({ ok: true }));
  await withServer(sni, async (_base, info) => {
    let response = await httpsRequest({
      port: info.port,
      path: "/json",
      tls: { servername: "localhost" },
    });
    assert.equal(response.commonName, "localhost");
    response = await httpsRequest({
      port: info.port,
      path: "/json",
      tls: { servername: "api.example.test" },
    });
    assert.equal(response.commonName, "api.example.test");
    response = await httpsRequest({
      port: info.port,
      path: "/json",
      tls: { servername: "other.example.test" },
    });
    assert.equal(response.commonName, "*.example.test");
    response = await httpsRequest({
      port: info.port,
      path: "/json",
      tls: { servername: "a.b.example.test" },
    });
    assert.equal(response.commonName, "localhost");
  });

  const mtls = createServer({
    https: {
      ...TLS_OPTIONS,
      ca: TLS_OPTIONS.cert,
      requestCert: true,
      rejectUnauthorized: true,
    },
  });
  mtls.get("/json", () => json({ ok: true }));
  await withServer(mtls, async (_base, info) => {
    await assert.rejects(
      httpsRequest({
        port: info.port,
        path: "/json",
        tls: { servername: "localhost" },
      }),
    );
    const response = await httpsRequest({
      port: info.port,
      path: "/json",
      tls: {
        servername: "localhost",
        ...CLIENT_TLS_OPTIONS,
      },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(JSON.parse(response.body.toString()), { ok: true });
  });

  const rotating = createServer({ https: TLS_OPTIONS });
  rotating.get("/json", () => json({ ok: true }));
  await withServer(rotating, async (_base, info) => {
    let response = await httpsRequest({
      port: info.port,
      path: "/json",
      tls: { servername: "localhost" },
    });
    assert.equal(response.commonName, "localhost");
    rotating.setSecureContext(SNI_TLS_OPTIONS);
    response = await httpsRequest({
      port: info.port,
      path: "/json",
      tls: { servername: "localhost" },
    });
    assert.equal(response.commonName, "api.example.test");
  });
});

test("Node-native TLS staples an attached OCSP response", { timeout: 20_000 }, async (context) => {
  const ocsp = readFileSync(
    new URL("./fixtures/localhost-ocsp.der", import.meta.url),
  );
  assert.throws(
    () => createServer({ ocspResponse: ocsp }),
    /ocspResponse requires https TLS options/,
  );
  const server = createServer({
    https: TLS_OPTIONS,
    ocspResponse: ocsp,
  });
  server.get("/json", () => json({ ok: true }));
  await withServer(server, async (_base, info) => {
    const result = await opensslStapling(
      info.port,
      fileURLToPath(new URL("./fixtures/localhost-cert.pem", import.meta.url)),
    );
    if (result.code === 127 || /ENOENT/.test(result.stderr)) {
      context.skip("openssl s_client is not available");
      return;
    }
    assert.equal(result.code, 0);
    assert.match(result.stdout, /OCSP Response Status: successful \(0x0\)/);
    assert.match(result.stdout, /Cert Status: good/);
  });
});

test("HTTP/2 carries request and response trailers", { timeout: 20_000 }, async () => {
  const server = createServer({ http2: true });
  server.raw("POST", "/trailers", (ctx) =>
    withTrailers(
      json({
        body: ctx.body?.toString("utf8"),
        requestTrailers: ctx.trailers,
      }),
      { "x-response-trailer": "done" },
    ),
  );
  server.get("/stream-trailers", () =>
    withTrailers(
      stream(
        (async function* () {
          yield "a";
          yield "b";
        })(),
      ),
      { "x-stream-trailer": "finished" },
    ),
  );
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const client = http2.connect(`http://127.0.0.1:${info.port}`);
  try {
    const response = await new Promise((resolve, reject) => {
      const chunks = [];
      let responseTrailers;
      let status = 0;
      const stream = client.request(
        { ":method": "POST", ":path": "/trailers" },
        { waitForTrailers: true },
      );
      stream.on("response", (headers) => {
        status = headers[":status"];
      });
      stream.on("wantTrailers", () => {
        stream.sendTrailers({ "x-request-trailer": "received" });
      });
      stream.on("trailers", (trailers) => {
        responseTrailers = trailers;
      });
      stream.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
      stream.on("end", () => {
        resolve({
          status,
          trailers: responseTrailers,
          body: Buffer.concat(chunks).toString("utf8"),
        });
      });
      stream.on("error", reject);
      stream.write("payload");
      stream.end();
    });
    assert.equal(response.status, 200);
    assert.equal(response.trailers["x-response-trailer"], "done");
    assert.deepEqual(JSON.parse(response.body), {
      body: "payload",
      requestTrailers: { "x-request-trailer": "received" },
    });

    const streamed = await new Promise((resolve, reject) => {
      const chunks = [];
      let responseTrailers;
      const stream = client.request({
        ":method": "GET",
        ":path": "/stream-trailers",
      });
      stream.on("trailers", (trailers) => {
        responseTrailers = trailers;
      });
      stream.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
      stream.on("end", () => {
        resolve({
          trailers: responseTrailers,
          body: Buffer.concat(chunks).toString("utf8"),
        });
      });
      stream.on("error", reject);
      stream.end();
    });
    assert.equal(streamed.trailers["x-stream-trailer"], "finished");
    assert.equal(streamed.body, "ab");
  } finally {
    client.close();
    await server.close();
  }
});

test("SQL session stores use dialect placeholders, expiry checks, and transactions", { timeout: 15_000 }, async () => {
  const rows = new Map();
  const calls = [];
  let transactionCalls = 0;
  const client = {
    async query(sql, params) {
      calls.push({ sql, params });
      if (sql.startsWith("SELECT data, expires_at")) {
        const row = rows.get(params[0]);
        return { rows: row === undefined ? [] : [row] };
      }
      if (sql.startsWith("DELETE FROM keldstone_sessions WHERE expires_at <= ")) {
        for (const [id, row] of rows) {
          if (row.expires_at <= params[0]) {
            rows.delete(id);
          }
        }
        return { rows: [] };
      }
      if (sql.startsWith("DELETE FROM keldstone_sessions WHERE id = ")) {
        rows.delete(params[0]);
        return { rows: [] };
      }
      if (sql.startsWith("INSERT INTO keldstone_sessions")) {
        rows.set(params[0], { data: params[1], expires_at: params[2] });
        return { rows: [] };
      }
      throw new Error(`unexpected SQL: ${sql}`);
    },
    async transaction(callback) {
      transactionCalls += 1;
      return callback(client);
    },
  };

  const store = new SqlSessionStore({ client, dialect: "postgres" });
  const expiresAt = Date.now() + 60_000;
  await store.save("session-1", {
    data: { user: "Ada", roles: ["admin"] },
    expiresAt,
  });
  assert.equal(transactionCalls, 1);
  assert.equal(rows.get("session-1").data, '{"user":"Ada","roles":["admin"]}');
  assert.deepEqual(await store.load("session-1"), {
    data: { user: "Ada", roles: ["admin"] },
    expiresAt,
  });
  assert.ok(
    calls.some(
      (call) =>
        call.sql ===
          "SELECT data, expires_at FROM keldstone_sessions WHERE id = $1" &&
        call.params[0] === "session-1",
    ),
  );

  await store.save("expired", { data: { user: "Grace" }, expiresAt: 1 });
  assert.equal(await store.load("expired"), undefined);
  await store.purgeExpired();
  assert.equal(rows.has("expired"), false);
  await store.delete("session-1");
  assert.equal(rows.has("session-1"), false);

  const sqlite = new SqlSessionStore({ client, dialect: "sqlite" });
  await sqlite.save("session-2", { data: { user: "Lin" }, expiresAt });
  assert.ok(
    calls.some(
      (call) =>
        call.sql ===
          "INSERT INTO keldstone_sessions (id, data, expires_at) VALUES (?, ?, ?)",
    ),
  );
  assert.equal(rows.get("session-2").data, '{"user":"Lin"}');
  assert.equal(CREATE_SESSIONS_TABLE_SQL.includes(SQL_SESSIONS_TABLE), true);
  assert.throws(
    () => new SqlSessionStore({ client: {}, dialect: "postgres" }),
    /must expose query/,
  );
});

test("Redis stores serialize sessions, rate limits, idempotency, and cache entries", { timeout: 15_000 }, async () => {
  const data = new Map();
  const actions = [];
  let evalHandler = () => undefined;
  const client = {
    async get(key) {
      return data.has(key) ? data.get(key) : null;
    },
    async set(key, value) {
      data.set(key, value);
      actions.push({ command: "set", key, value });
      return "OK";
    },
    async del(key) {
      data.delete(key);
      actions.push({ command: "del", key });
      return 1;
    },
    async eval(script, keys, args) {
      actions.push({ command: "eval", script, keys, args });
      return evalHandler(script, keys, args);
    },
  };

  const sessions = new RedisSessionStore({ client, prefix: "cache" });
  const expiresAt = Date.now() + 60_000;
  await sessions.save("s1", { data: { user: "Ada" }, expiresAt });
  assert.equal(data.has("cache:session:s1"), true);
  assert.deepEqual(await sessions.load("s1"), {
    data: { user: "Ada" },
    expiresAt: Math.trunc(expiresAt),
  });
  await sessions.save("s1", { data: { user: "Ada" }, expiresAt: 1 });
  assert.equal(data.has("cache:session:s1"), false);
  data.set(
    "cache:session:stale",
    JSON.stringify({ data: { user: "old" }, expires_at_ms: 1 }),
  );
  assert.equal(await sessions.load("stale"), undefined);
  assert.equal(data.has("cache:session:stale"), false);
  data.set("cache:session:s1", JSON.stringify({ data: { user: "Ada" }, expires_at_ms: expiresAt }));
  await sessions.delete("s1");
  assert.equal(data.has("cache:session:s1"), false);

  const limits = new RedisRateLimitStore({ client, prefix: "app" });
  let replies = [
    [1, 5000],
    [1, 2, 2500],
    [0, 0, 900],
  ];
  evalHandler = () => replies.shift();
  let decision = await limits.decide("ip:1", "fixed-window", 2, 1000);
  assert.deepEqual(decision, { allowed: true, remaining: 1, resetSeconds: 5 });
  decision = await limits.decide("ip:1", "sliding-window-counter", 2, 1000);
  assert.deepEqual(decision, { allowed: true, remaining: 2, resetSeconds: 3 });
  decision = await limits.decide("ip:1", "token-bucket", 2, 1000);
  assert.deepEqual(decision, { allowed: false, remaining: 0, resetSeconds: 1 });
  const rateCalls = actions.filter((action) => action.command === "eval").slice(-3);
  assert.deepEqual(rateCalls.map((call) => call.keys[0]), [
    "app:ratelimit:ip:1",
    "app:ratelimit:sliding:ip:1",
    "app:ratelimit:token:ip:1",
  ]);

  replies = [];
  evalHandler = () => replies.shift();
  const idempotency = new RedisIdempotencyStore({ client });
  replies.push(JSON.stringify({ status: "acquired" }));
  assert.deepEqual(
    await idempotency.begin("key", "fp", 60_000, 1234),
    { kind: "acquired" },
  );
  replies.push(JSON.stringify({ status: "pending", retry_after: 500 }));
  assert.deepEqual(
    await idempotency.begin("key", "fp", 60_000, 1234),
    { kind: "in-progress", retryAfterMs: 500 },
  );
  const wire = {
    status: 201,
    headers: [["content-type", Buffer.from("application/json").toString("base64")]],
    body: Buffer.from("created").toString("base64"),
  };
  replies.push(JSON.stringify({ status: "completed", response: JSON.stringify(wire) }));
  assert.deepEqual(await idempotency.begin("key", "fp", 60_000, 1234), {
    kind: "completed",
    response: {
      status: 201,
      headers: [{ name: "content-type", value: "application/json" }],
      body: Buffer.from("created"),
    },
  });
  replies.push(JSON.stringify({ status: "mismatch" }));
  assert.deepEqual(
    await idempotency.begin("key", "other", 60_000, 1234),
    { kind: "mismatch" },
  );
  replies.push(1);
  await idempotency.complete(
    "key",
    "fp",
    { status: 200, headers: [], body: Buffer.from("ok") },
    99,
  );
  replies.push(0);
  await assert.rejects(
    idempotency.complete(
      "key",
      "fp",
      { status: 200, headers: [], body: Buffer.from("ok") },
      99,
    ),
    /no longer pending/,
  );
  replies.push(1);
  await idempotency.abort("key", "fp");
  const idemCalls = actions.filter((action) => action.command === "eval").slice(-3);
  assert.ok(idemCalls.every((call) => call.keys[0] === "keldstone:idempotency:key"));

  const cache = new RedisResponseCacheStore({ client, prefix: "cache" });
  const cached = {
    status: 200,
    headers: [{ name: "content-type", value: "text/plain" }],
    body: Buffer.from("cached"),
    storedAt: Date.now(),
    expiresAt: Date.now() + 60_000,
  };
  await cache.put("k", cached);
  assert.equal(data.has("cache:response-cache:k"), true);
  const loaded = await cache.get("k");
  assert.equal(loaded.status, 200);
  assert.deepEqual(loaded.headers, [{ name: "content-type", value: "text/plain" }]);
  assert.deepEqual(loaded.body, Buffer.from("cached"));
  await cache.put("expired", { ...cached, expiresAt: 1 });
  assert.equal(data.has("cache:response-cache:expired"), false);
  assert.equal(await cache.get("missing"), undefined);
  assert.throws(
    () => new RedisSessionStore({ client: {}, prefix: "x" }),
    /must expose get/,
  );
});

test("JWT, JWKS, OIDC, and bearer middleware verify claims and principals", { timeout: 20_000 }, async () => {
  const rsa = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const ec = generateKeyPairSync("ec", { namedCurve: "P-256" });
  const ed = generateKeyPairSync("ed25519");
  const rsaJwk = {
    ...rsa.publicKey.export({ format: "jwk" }),
    kid: "rsa",
    alg: "RS256",
    use: "sig",
  };
  const ecJwk = {
    ...ec.publicKey.export({ format: "jwk" }),
    kid: "ec",
    alg: "ES256",
    use: "sig",
  };
  const edJwk = {
    ...ed.publicKey.export({ format: "jwk" }),
    kid: "ed",
    alg: "EdDSA",
    use: "sig",
  };
  const nowMs = Date.UTC(2026, 0, 1, 0, 0, 0);
  const now = () => nowMs;
  const encode = (value) =>
    Buffer.from(JSON.stringify(value), "utf8").toString("base64url");
  const sign = (header, claims, key, algorithm) => {
    const input = `${encode(header)}.${encode(claims)}`;
    let signature;
    if (algorithm === "RS256") {
      signature = cryptoSign("sha256", Buffer.from(input), key);
    } else if (algorithm === "ES256") {
      signature = cryptoSign("sha256", Buffer.from(input), {
        key,
        dsaEncoding: "ieee-p1363",
      });
    } else if (algorithm === "EdDSA") {
      signature = cryptoSign(null, Buffer.from(input), key);
    } else if (algorithm === "HS256") {
      signature = createHmac("sha256", key).update(input).digest();
    } else {
      throw new Error(`unsupported test algorithm ${algorithm}`);
    }
    return `${input}.${signature.toString("base64url")}`;
  };
  const nowSeconds = Math.floor(nowMs / 1000);
  const baseClaims = {
    iss: "https://issuer.example",
    aud: "client",
    sub: "ada",
    exp: nowSeconds + 60,
    nbf: nowSeconds - 1,
    roles: ["admin", "editor"],
    scope: "read write",
  };
  const verifier = new JwtVerifier({
    jwks: { keys: [rsaJwk, ecJwk, edJwk] },
    issuers: ["https://issuer.example"],
    audiences: ["client"],
    now,
  });
  const rsaToken = sign({ alg: "RS256", kid: "rsa", typ: "JWT" }, baseClaims, rsa.privateKey, "RS256");
  let verified = await verifier.verify(rsaToken);
  assert.equal(verified.subject, "ada");
  assert.equal(verified.issuer, "https://issuer.example");
  assert.deepEqual(verified.roles, ["admin", "editor"]);
  assert.deepEqual(verified.scopes, ["read", "write"]);
  assert.equal(verified.header.alg, "RS256");
  verified = await verifier.verify(
    sign({ alg: "ES256", kid: "ec" }, baseClaims, ec.privateKey, "ES256"),
  );
  assert.equal(verified.subject, "ada");
  verified = await verifier.verify(
    sign({ alg: "EdDSA", kid: "ed" }, baseClaims, ed.privateKey, "EdDSA"),
  );
  assert.equal(verified.subject, "ada");

  const expectCode = (promise, code) =>
    assert.rejects(promise, (error) => {
      assert.ok(error instanceof JwtError);
      assert.equal(error.code, code);
      return true;
    });
  await expectCode(verifier.verify("not-a-jwt"), "invalid_token");
  await expectCode(
    verifier.verify(
      sign(
        { alg: "RS256", kid: "rsa" },
        { ...baseClaims, exp: nowSeconds - 100 },
        rsa.privateKey,
        "RS256",
      ),
    ),
    "invalid_token",
  );
  await expectCode(
    verifier.verify(
      sign(
        { alg: "RS256", kid: "rsa" },
        { ...baseClaims, nbf: nowSeconds + 100 },
        rsa.privateKey,
        "RS256",
      ),
    ),
    "invalid_token",
  );
  await expectCode(
    verifier.verify(
      sign(
        { alg: "RS256", kid: "rsa" },
        { ...baseClaims, iss: "https://other.example" },
        rsa.privateKey,
        "RS256",
      ),
    ),
    "invalid_token",
  );
  await expectCode(
    verifier.verify(
      sign(
        { alg: "RS256", kid: "rsa" },
        { ...baseClaims, aud: "other-client" },
        rsa.privateKey,
        "RS256",
      ),
    ),
    "invalid_token",
  );
  await expectCode(
    verifier.verify(
      sign(
        { alg: "RS256", kid: "rsa" },
        { ...baseClaims, exp: undefined },
        rsa.privateKey,
        "RS256",
      ),
    ),
    "invalid_token",
  );
  await expectCode(
    verifier.verify(
      sign({ alg: "RS256", kid: "rsa", jwk: rsaJwk }, baseClaims, rsa.privateKey, "RS256"),
    ),
    "invalid_token",
  );
  await expectCode(
    verifier.verify(
      sign({ alg: "RS256", kid: "missing" }, baseClaims, rsa.privateKey, "RS256"),
    ),
    "missing_key",
  );
  await expectCode(
    verifier.verify(
      sign({ alg: "HS256" }, baseClaims, "secret", "HS256"),
    ),
    "unsupported_algorithm",
  );
  const smallVerifier = new JwtVerifier({
    jwks: { keys: [rsaJwk] },
    maxTokenBytes: 10,
    now,
  });
  await expectCode(smallVerifier.verify(rsaToken), "token_too_large");
  assert.throws(
    () => new JwtVerifier({}),
    (error) => error instanceof JwtError && error.code === "invalid_configuration",
  );
  assert.throws(
    () => new JwtVerifier({ jwks: { url: "http://issuer.example/jwks" } }),
    /must use HTTPS/,
  );

  const hmacVerifier = new JwtVerifier({
    secret: "shared-secret",
    algorithms: ["HS256"],
    issuers: ["https://issuer.example"],
    audiences: ["client"],
    now,
  });
  assert.equal(
    (await hmacVerifier.verify(
      sign({ alg: "HS256" }, baseClaims, "shared-secret", "HS256"),
    )).subject,
    "ada",
  );

  const fetchCalls = [];
  const fetchMock = async (url) => {
    fetchCalls.push(String(url));
    let body;
    if (String(url).endsWith("/.well-known/openid-configuration")) {
      body = {
        issuer: "https://issuer.example",
        jwks_uri: "https://issuer.example/jwks",
        id_token_signing_alg_values_supported: ["RS256", "ES256"],
      };
    } else if (String(url) === "https://issuer.example/jwks") {
      body = { keys: [rsaJwk, ecJwk] };
    } else {
      throw new Error(`unexpected fetch ${String(url)}`);
    }
    return new Response(JSON.stringify(body), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  };
  const oidc = await oidcJwtVerifier({
    issuer: "https://issuer.example",
    clientId: "client",
    fetch: fetchMock,
    now,
  });
  const nonceToken = sign(
    { alg: "RS256", kid: "rsa" },
    { ...baseClaims, nonce: "n-1" },
    rsa.privateKey,
    "RS256",
  );
  assert.equal((await oidc.verify(nonceToken, { nonce: "n-1" })).subject, "ada");
  await expectCode(oidc.verify(nonceToken, { nonce: "wrong" }), "invalid_token");
  assert.equal(fetchCalls[0], "https://issuer.example/.well-known/openid-configuration");
  assert.equal(fetchCalls.filter((url) => url.endsWith("/jwks")).length, 1);
  assert.equal(fetchCalls.filter((url) => url.endsWith("/jwks")).length, 1);
  assert.throws(
    () => new JwtVerifier({ jwks: { url: "http://issuer.example/jwks" } }),
    /HTTPS/,
  );

  const server = createServer();
  server.use(jwtAuthentication(verifier));
  server.get("/me", (ctx) =>
    json({
      subject: ctx.principal?.subject ?? null,
      roles: ctx.principal?.roles ?? [],
      scopes: ctx.principal?.scopes ?? [],
    }),
  );
  await withServer(server, async (base) => {
    let response = await fetch(`${base}/me`);
    assert.equal(response.status, 401);
    assert.equal(response.headers.get("www-authenticate"), "Bearer");
    response = await fetch(`${base}/me`, {
      headers: { authorization: "Bearer bad" },
    });
    assert.equal(response.status, 401);
    assert.equal(
      response.headers.get("www-authenticate"),
      'Bearer error="invalid_token"',
    );
    response = await fetch(`${base}/me`, {
      headers: { authorization: `Bearer ${rsaToken}` },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      subject: "ada",
      roles: ["admin", "editor"],
      scopes: ["read", "write"],
    });
  });

  const optional = createServer();
  optional.use(jwtAuthentication(verifier, { optional: true }));
  optional.get("/me", (ctx) => json({ subject: ctx.principal?.subject ?? null }));
  await withServer(optional, async (base) => {
    let response = await fetch(`${base}/me`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { subject: null });
    response = await fetch(`${base}/me`, {
      headers: { authorization: "Bearer bad" },
    });
    assert.equal(response.status, 401);
  });

  const outageVerifier = new JwtVerifier({
    jwks: { url: "https://issuer.example/jwks" },
    fetch: async () => {
      throw new Error("jwks down");
    },
    now,
  });
  const outage = createServer();
  outage.use(jwtAuthentication(outageVerifier));
  outage.get("/me", () => json({ ok: true }));
  await withServer(outage, async (base) => {
    const response = await fetch(`${base}/me`, {
      headers: { authorization: `Bearer ${rsaToken}` },
    });
    assert.equal(response.status, 503);
    assert.equal((await response.json()).detail, "JWT key set is unavailable");
  });
});

test("Argon2id password hashes use PHC strings, bounds, and rehash detection", { timeout: 15_000 }, async (t) => {
  const hasher = new PasswordHasher({
    memoryKiB: 1024,
    iterations: 1,
    parallelism: 1,
  });
  let hash;
  try {
    hash = await hasher.hash("correct horse");
  } catch (error) {
    if (error instanceof PasswordError && error.code === "unavailable") {
      t.skip("Argon2id is unavailable in this Node.js runtime");
      return;
    }
    throw error;
  }
  assert.match(hash, /^\$argon2id\$v=19\$m=1024,t=1,p=1\$/);
  assert.equal(await hasher.verify("correct horse", hash), true);
  assert.equal(await hasher.verify("wrong horse", hash), false);
  assert.equal(hasher.verifySync("correct horse", hash), true);
  assert.equal(hasher.verifySync("wrong horse", hash), false);
  const syncHash = hasher.hashSync("synchronously");
  assert.equal(hasher.verifySync("synchronously", syncHash), true);
  assert.equal(await hasher.verify("synchronously", syncHash), true);
  assert.equal(hasher.needsRehash(hash), false);
  assert.equal(hasher.needsRehash(syncHash), false);
  assert.equal(new PasswordHasher().needsRehash(hash), true);
  assert.equal(hasher.needsRehash("not-a-phc-hash"), true);
  assert.equal(await hasher.verify("correct horse", "not-a-phc-hash"), false);
  assert.equal(hasher.verifySync("correct horse", "not-a-phc-hash"), false);
  assert.equal(
    await hasher.verify("wrong", "$argon2i$v=19$m=1024,t=1,p=1$AAAA$AAAA"),
    false,
  );

  const tooLong = "a".repeat(MAX_PASSWORD_BYTES + 1);
  await assert.rejects(hasher.hash(tooLong), (error) => {
    assert.ok(error instanceof PasswordError);
    assert.equal(error.code, "password_too_long");
    return true;
  });
  assert.throws(() => hasher.hashSync(tooLong), /maximum supported length/);
  assert.throws(
    () => new PasswordHasher({ memoryKiB: 8, iterations: 1, parallelism: 1 }),
    /exceed eight times/,
  );
  assert.throws(() => new PasswordHasher({ iterations: 0 }), /iterations/);
});

test("Casbin guards authorize matched route templates and fail closed", { timeout: 15_000 }, async () => {
  const calls = [];
  const enforcer = {
    enforce(subject, object, method) {
      calls.push({ subject, object, method });
      if (subject === "throw") {
        throw new Error("policy engine failed");
      }
      return (
        subject === "ada" &&
        object === "/users/{id}" &&
        method === "GET"
      );
    },
  };
  const server = createServer();
  server.use(async (ctx, next) => {
    const user = ctx.headers["x-user"];
    if (typeof user === "string" && user.length > 0) {
      ctx.principal = new Principal(user);
    }
    return next();
  });
  server.get("/users/{id}", {
    guards: [casbinGuard(enforcer)],
    handler: (ctx) => json({ id: ctx.params.id }),
  });
  await withServer(server, async (base) => {
    let response = await fetch(`${base}/users/7`);
    assert.equal(response.status, 401);
    response = await fetch(`${base}/users/7`, {
      headers: { "x-user": "ada" },
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { id: "7" });
    assert.deepEqual(calls[0], {
      subject: "ada",
      object: "/users/{id}",
      method: "GET",
    });
    response = await fetch(`${base}/users/7`, {
      headers: { "x-user": "grace" },
    });
    assert.equal(response.status, 403);
    response = await fetch(`${base}/users/7`, {
      headers: { "x-user": "throw" },
    });
    assert.equal(response.status, 403);
  });
  assert.throws(
    () => new CasbinAuthorizer({}),
    /must expose enforce/,
  );
});

test("Node CLI scaffolds projects and inspects manifests and OpenAPI", { timeout: 20_000 }, async () => {
  const cli = fileURLToPath(new URL("../dist/cli.js", import.meta.url));
  const workspace = mkdtempSync(path.join(tmpdir(), "keldstone-node-cli-"));
  try {
    const run = (args, options = {}) =>
      spawnSync(process.execPath, [cli, ...args], {
        cwd: options.cwd ?? workspace,
        encoding: "utf8",
      });
    let result = run(["new", "api-app", "--template", "api"]);
    assert.equal(result.status, 0, result.stderr);
    for (const file of [
      "package.json",
      "tsconfig.json",
      "src/app.ts",
      "src/server.ts",
      "src/export.ts",
      "README.md",
      "Dockerfile",
      ".gitignore",
    ]) {
      assert.equal(existsSync(path.join(workspace, "api-app", file)), true, file);
    }
    assert.match(
      readFileSync(path.join(workspace, "api-app", "package.json"), "utf8"),
      /"keldstone-node"/,
    );
    assert.equal(
      readFileSync(path.join(workspace, "api-app", "src", "app.ts"), "utf8").includes('"/users/{id}"'),
      true,
    );
    result = run(["new", "api-app"]);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /already exists/);
    result = run(["new", "web-app", "--template", "web"]);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(
      existsSync(path.join(workspace, "web-app", "public", "index.html")),
      true,
    );
    assert.match(
      readFileSync(path.join(workspace, "web-app", "src", "app.ts"), "utf8"),
      /serveStatic/,
    );
    result = run(["new", "full-app", "--template", "full"]);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(
      existsSync(path.join(workspace, "full-app", "src", "session_store.ts")),
      true,
    );
    assert.match(
      readFileSync(path.join(workspace, "full-app", "src", "app.ts"), "utf8"),
      /sessions:/,
    );

    const manifest = path.join(workspace, "manifest.json");
    writeFileSync(
      manifest,
      JSON.stringify({
        version: 1,
        routes: [
          {
            method: "GET",
            path: "/users/{id}",
            operationId: "getUser",
            input: { path: [], query: [], body: null },
            response: { status: 200, body: null },
          },
        ],
      }),
    );
    result = run(["routes", "manifest.json"]);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /GET\s+\/users\/\{id\}\s+getUser/);

    const openapi = path.join(workspace, "openapi.json");
    writeFileSync(
      openapi,
      JSON.stringify({
        openapi: "3.1.0",
        info: { title: "Test", version: "1.0.0" },
        paths: {
          "/health": {
            get: { operationId: "getHealth", summary: "Health check" },
          },
        },
      }),
    );
    result = run(["openapi", "openapi.json"]);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(JSON.parse(result.stdout).openapi, "3.1.0");
    writeFileSync(openapi, JSON.stringify({ openapi: "3.0.0", paths: {} }));
    result = run(["openapi", "openapi.json"]);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /OpenAPI 3.1/);

    const generatorDir = path.join(workspace, "node_modules", ".bin");
    mkdirSync(generatorDir, { recursive: true });
    const generator = path.join(generatorDir, "keldstone-client-gen");
    writeFileSync(
      generator,
      "#!/bin/sh\nprintf '%s' \"$1\" > generated.txt\n",
    );
    chmodSync(generator, 0o755);
    result = run(["client", "manifest.json", "client.ts"]);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(
      readFileSync(path.join(workspace, "generated.txt"), "utf8"),
      "manifest.json",
    );
  } finally {
    rmSync(workspace, { recursive: true, force: true });
  }
});
