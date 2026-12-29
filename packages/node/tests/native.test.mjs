import test from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, rmSync } from "node:fs";
import http from "node:http";
import http2 from "node:http2";
import https from "node:https";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { z } from "zod";

import {
  createServer,
  json,
  stream,
  text,
  withHeaders,
  withTrailers,
} from "../dist/index.js";

const packageRoot = fileURLToPath(new URL("..", import.meta.url));
const repoRoot = resolve(packageRoot, "..", "..");
const require = createRequire(import.meta.url);

function buildAddon() {
  const build = spawnSync(
    "cargo",
    ["build", "-p", "keldstone-node-native"],
    { cwd: repoRoot, encoding: "utf8" },
  );
  if (build.status !== 0) {
    throw new Error(
      `native addon build failed:\n${build.stdout}\n${build.stderr}`,
    );
  }
  const extension =
    process.platform === "win32"
      ? "dll"
      : process.platform === "darwin"
        ? "dylib"
        : "so";
  const prefix = process.platform === "win32" ? "" : "lib";
  const targetRoot = resolve(
    repoRoot,
    process.env.CARGO_TARGET_DIR ?? "target",
  );
  const source = join(
    targetRoot,
    "debug",
    `${prefix}keldstone_node_native.${extension}`,
  );
  const directory = join(packageRoot, ".native-test");
  mkdirSync(directory, { recursive: true });
  const path = join(directory, "keldstone_node_native.node");
  copyFileSync(source, path);
  return { path, directory };
}

test("native addon dispatches HTTP/1.1 through the shared TypeScript layer", { timeout: 120_000 }, async () => {
  const { path, directory } = buildAddon();
  const addon = require(path);
  const server = createServer({ requestTimeoutMs: 80, cancellation: true });
  server.use(async (_ctx, next) => {
    const response = await next();
    return withHeaders(response, { "x-native": "yes" });
  });
  server.get("/json", () => json({ ok: true }));
  server.get("/users/{id}", (ctx) => json({ id: ctx.params.id }));
  server.post("/echo", (ctx) => {
    const body = ctx.body;
    return json({ bytes: Buffer.isBuffer(body) ? body.length : -1 });
  });
  server.raw("POST", "/meta/{id}", (ctx) =>
    json({
      version: ctx.version,
      target: ctx.target,
      protocol: ctx.protocol ?? null,
      peerPort: typeof ctx.peerPort,
      body: ctx.body?.length ?? -1,
    }),
  );
  server.get("/stream", () =>
    stream(
      (async function* () {
        yield "a";
        yield "b";
      })(),
    ),
  );
  server.get("/slow", async (ctx) => {
    await ctx.cancellation?.cancelled();
    return text("late");
  });
  const dispatch = server.createNativeDispatcher();
  const info = addon.listen("127.0.0.1", 0, dispatch, { timeout: 30_000 });
  try {
    let response = await fetch(`http://127.0.0.1:${info.port}/json`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { ok: true });

    response = await fetch(`http://127.0.0.1:${info.port}/users/abc?x=1`);
    assert.deepEqual(await response.json(), { id: "abc" });

    response = await fetch(`http://127.0.0.1:${info.port}/echo`, {
      method: "POST",
      headers: { "content-type": "application/octet-stream" },
      body: Buffer.from("hello"),
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { bytes: 5 });

    response = await fetch(`http://127.0.0.1:${info.port}/meta/42?x=1`, {
      method: "POST",
      body: "abc",
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      version: "1.1",
      target: "/meta/42?x=1",
      protocol: null,
      peerPort: "number",
      body: 3,
    });

    response = await fetch(`http://127.0.0.1:${info.port}/stream`);
    assert.equal(response.status, 200);
    assert.equal(await response.text(), "ab");

    response = await fetch(`http://127.0.0.1:${info.port}/missing`);
    assert.equal(response.status, 404);

    response = await fetch(`http://127.0.0.1:${info.port}/slow`);
    assert.equal(response.status, 504);
  } finally {
    await addon.close(info.server);
    await server.close();
    rmSync(directory, { recursive: true, force: true });
  }
});

const TLS_OPTIONS = {
  cert: readFileSync(
    new URL("./fixtures/localhost-cert.pem", import.meta.url),
    "utf8",
  ),
  key: readFileSync(
    new URL("./fixtures/localhost-key.pem", import.meta.url),
    "utf8",
  ),
};

function httpsGet(port, path) {
  return new Promise((resolve, reject) => {
    const request = https.get(
      {
        host: "127.0.0.1",
        port,
        path,
        rejectUnauthorized: false,
        agent: false,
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
  });
}

function h2Get(port, path, secure) {
  return new Promise((resolve, reject) => {
    const session = http2.connect(
      `${secure ? "https" : "http"}://127.0.0.1:${port}`,
      secure ? { rejectUnauthorized: false } : {},
    );
    session.on("error", reject);
    const stream = session.request({ ":method": "GET", ":path": path });
    let status = 0;
    const chunks = [];
    stream.on("response", (headers) => {
      status = headers[":status"];
    });
    stream.on("data", (chunk) => chunks.push(chunk));
    stream.on("error", reject);
    stream.on("end", () => {
      session.close();
      resolve({
        status,
        body: Buffer.concat(chunks).toString("utf8"),
      });
    });
    stream.end();
  });
}

test("native addon supports native TLS, h2c, and secure HTTP/2", { timeout: 120_000 }, async () => {
  const { path, directory } = buildAddon();
  const addon = require(path);
  try {
    for (const [name, options, secure, scheme] of [
      ["tls", TLS_OPTIONS, false, "https"],
      ["h2c", { http2: true }, false, "http"],
      ["http2", { ...TLS_OPTIONS, http2: true }, true, "https"],
    ]) {
      const server = createServer();
      server.get("/json", (ctx) => json({ ok: true, scheme: ctx.scheme }));
      const dispatch = server.createNativeDispatcher({ scheme });
      const info = addon.listen("127.0.0.1", 0, dispatch, options);
      try {
        const response =
          name === "tls"
            ? await httpsGet(info.port, "/json")
            : await h2Get(info.port, "/json", secure);
        assert.equal(response.status, 200, name);
        assert.deepEqual(JSON.parse(response.body), {
          ok: true,
          scheme,
        });
      } finally {
        await addon.close(info.server);
        await server.close();
      }
    }

    const invalid = createServer();
    invalid.get("/json", () => json({ ok: true }));
    const invalidDispatch = invalid.createNativeDispatcher();
    assert.throws(
      () =>
        addon.listen("127.0.0.1", 0, invalidDispatch, {
          cert: TLS_OPTIONS.cert,
        }),
      /requires both cert and key/,
    );
    await invalid.close();
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

function httpGet(port, path) {
  return new Promise((resolve, reject) => {
    http
      .get(
        {
          host: "127.0.0.1",
          port,
          path,
          agent: false,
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
      )
      .on("error", reject);
  });
}

test("native addon streams response chunks before the stream ends", { timeout: 120_000 }, async () => {
  const { path, directory } = buildAddon();
  const addon = require(path);
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const server = createServer();
  server.get("/json", () => json({ ok: true }));
  server.get("/stream", () =>
    stream(
      (async function* () {
        yield "a";
        await gate;
        yield "b";
      })(),
    ),
  );
  server.get("/chunks", () =>
    stream(
      (async function* () {
        for (let index = 0; index < 50; index += 1) {
          yield `chunk-${index};`;
        }
      })(),
    ),
  );
  const dispatch = server.createNativeDispatcher({
    streaming: {
      writeChunk: (id, chunk) => addon.streamChunk(id, Buffer.from(chunk)),
      endStream: (id) => addon.streamEnd(id),
      abortStream: (id) => addon.streamAbort(id),
    },
  });
  const info = addon.listen("127.0.0.1", 0, dispatch, {
    timeout: 30_000,
    streaming: true,
    capacity: 1,
  });
  try {
    const buffered = await httpGet(info.port, "/json");
    assert.equal(buffered.status, 200);
    assert.deepEqual(JSON.parse(buffered.body), { ok: true });

    const chunksResponse = await httpGet(info.port, "/chunks");
    assert.equal(chunksResponse.status, 200);
    assert.equal(
      chunksResponse.body,
      Array.from({ length: 50 }, (_, index) => `chunk-${index};`).join(""),
    );

    let firstChunkResolve;
    let firstChunkReject;
    const firstChunk = new Promise((resolve, reject) => {
      firstChunkResolve = resolve;
      firstChunkReject = reject;
    });
    const chunks = [];
    const ended = new Promise((resolve, reject) => {
      const request = http.get(
        {
          host: "127.0.0.1",
          port: info.port,
          path: "/stream",
          agent: false,
        },
        (response) => {
          assert.equal(response.statusCode, 200);
          response.on("data", (chunk) => {
            chunks.push(chunk);
            if (chunks.length === 1) {
              firstChunkResolve();
            }
          });
          response.on("end", resolve);
          response.on("error", reject);
        },
      );
      request.on("error", reject);
    });
    const timer = setTimeout(
      () => firstChunkReject(new Error("first chunk was not streamed")),
      5_000,
    );
    try {
      await firstChunk;
      clearTimeout(timer);
      assert.equal(Buffer.concat(chunks).toString("utf8"), "a");
      release();
      await ended;
      assert.equal(Buffer.concat(chunks).toString("utf8"), "ab");
    } catch (error) {
      clearTimeout(timer);
      release();
      throw error;
    }
  } finally {
    await addon.close(info.server);
    await server.close();
    rmSync(directory, { recursive: true, force: true });
  }
});

test("native addon streams request chunks before the client finishes", { timeout: 120_000 }, async () => {
  const { path, directory } = buildAddon();
  const addon = require(path);
  const server = createServer({ streamRequestBodies: true });
  let firstChunkResolve;
  const firstChunk = new Promise((resolve) => {
    firstChunkResolve = resolve;
  });
  server.post("/json", {
    body: z.any(),
    handler: (ctx) => json(ctx.body),
  });
  server.raw(
    "POST",
    "/upload",
    async (ctx) => {
      let total = 0;
      if (ctx.bodyStream !== undefined) {
        for await (const chunk of ctx.bodyStream) {
          total += chunk.length;
          firstChunkResolve();
        }
      }
      return json({ total });
    },
    { streamRequestBodies: true },
  );
  let reads = 0;
  const dispatch = server.createNativeDispatcher({
    requestStreaming: {
      readChunk: (id) => {
        reads += 1;
        return addon.requestChunk(id);
      },
    },
  });
  const info = addon.listen("127.0.0.1", 0, dispatch, {
    timeout: 30_000,
    requestStreaming: true,
  });
  try {
    let clientRequest;
    const responsePromise = new Promise((resolve, reject) => {
      const request = http.request(
        {
          host: "127.0.0.1",
          port: info.port,
          path: "/upload",
          method: "POST",
          headers: { "content-type": "application/octet-stream" },
          agent: false,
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
          response.on("error", reject);
        },
      );
      request.on("error", reject);
      request.write("hello");
      clientRequest = request;
    });
    let timer;
    try {
      await Promise.race([
        firstChunk,
        new Promise((_, reject) => {
          timer = setTimeout(
            () => reject(new Error("request chunks were not streamed")),
            5_000,
          );
        }),
      ]);
    } finally {
      clearTimeout(timer);
    }
    clientRequest.write(" world");
    clientRequest.end();
    const response = await responsePromise;
    assert.equal(response.status, 200);
    assert.deepEqual(JSON.parse(response.body), { total: 11 });
    assert.ok(reads >= 2);

    const typed = await fetch(`http://127.0.0.1:${info.port}/json`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ value: 7 }),
    });
    assert.equal(typed.status, 200);
    assert.deepEqual(await typed.json(), { value: 7 });
  } finally {
    await addon.close(info.server);
    await server.close();
    rmSync(directory, { recursive: true, force: true });
  }
});

test("native addon wires HTTP/3 options and validates their TLS requirement", { timeout: 120_000 }, async () => {
  const { path, directory } = buildAddon();
  const addon = require(path);
  const server = createServer();
  server.get("/json", () => json({ ok: true }));
  const dispatch = server.createNativeDispatcher({ scheme: "https" });
  try {
    assert.throws(
      () => addon.listen("127.0.0.1", 0, dispatch, { http3: true }),
      /HTTP\/3 requires a TLS configuration/,
    );
    assert.throws(
      () => addon.listen("127.0.0.1", 0, dispatch, { earlyData: true }),
      /early data requires HTTP\/3/,
    );
  } finally {
    await server.close();
  }

  const h3Server = createServer();
  h3Server.get("/json", () => json({ ok: true }));
  const h3Dispatch = h3Server.createNativeDispatcher({ scheme: "https" });
  const info = addon.listen("127.0.0.1", 0, h3Dispatch, {
    timeout: 30_000,
    ...TLS_OPTIONS,
    http2: true,
    http3: true,
  });
  try {
    assert.ok(info.port > 0);
  } finally {
    await addon.close(info.server);
    await h3Server.close();
    rmSync(directory, { recursive: true, force: true });
  }
});

const SNI_TLS_OPTIONS = {
  cert: readFileSync(
    new URL("./fixtures/sni-cert.pem", import.meta.url),
    "utf8",
  ),
  key: readFileSync(
    new URL("./fixtures/sni-key.pem", import.meta.url),
    "utf8",
  ),
};

const WILDCARD_TLS_OPTIONS = {
  cert: readFileSync(
    new URL("./fixtures/wildcard-cert.pem", import.meta.url),
    "utf8",
  ),
  key: readFileSync(
    new URL("./fixtures/wildcard-key.pem", import.meta.url),
    "utf8",
  ),
};

const CLIENT_TLS_OPTIONS = {
  cert: readFileSync(
    new URL("./fixtures/client-cert.pem", import.meta.url),
    "utf8",
  ),
  key: readFileSync(
    new URL("./fixtures/client-key.pem", import.meta.url),
    "utf8",
  ),
};

function httpsPeer(port, path, options = {}) {
  return new Promise((resolve, reject) => {
    const request = https.get(
      {
        host: "127.0.0.1",
        port,
        path,
        rejectUnauthorized: false,
        agent: false,
        ...options,
      },
      (response) => {
        const certificate = response.socket.getPeerCertificate();
        const chunks = [];
        response.on("data", (chunk) => chunks.push(chunk));
        response.on("end", () => {
          resolve({
            status: response.statusCode,
            body: Buffer.concat(chunks).toString("utf8"),
            commonName: certificate?.subject?.CN,
          });
        });
      },
    );
    request.on("error", reject);
  });
}

test("native addon supports SNI, wildcard certificates, reload, and OCSP", { timeout: 120_000 }, async () => {
  const { path, directory } = buildAddon();
  const addon = require(path);
  const server = createServer();
  server.get("/json", () => json({ ok: true }));
  const dispatch = server.createNativeDispatcher({ scheme: "https" });
  const info = addon.listen("127.0.0.1", 0, dispatch, {
    timeout: 30_000,
    ...TLS_OPTIONS,
    sni: [
      { name: "api.example.test", ...SNI_TLS_OPTIONS },
      { name: "*.example.test", ...WILDCARD_TLS_OPTIONS },
    ],
    ocsp: Buffer.from("test-ocsp-response"),
  });
  try {
    assert.equal(
      (await httpsPeer(info.port, "/json", { servername: "localhost" })).commonName,
      "localhost",
    );
    assert.equal(
      (
        await httpsPeer(info.port, "/json", {
          servername: "api.example.test",
        })
      ).commonName,
      "api.example.test",
    );
    assert.equal(
      (
        await httpsPeer(info.port, "/json", {
          servername: "other.example.test",
        })
      ).commonName,
      "*.example.test",
    );

    assert.equal(
      addon.reloadCertificate(
        info.server,
        SNI_TLS_OPTIONS.cert,
        SNI_TLS_OPTIONS.key,
      ),
      true,
    );
    assert.equal(
      (await httpsPeer(info.port, "/json", { servername: "localhost" })).commonName,
      "api.example.test",
    );
    assert.equal(
      addon.reloadCertificate(info.server, TLS_OPTIONS.cert, TLS_OPTIONS.key),
      true,
    );
    assert.equal(
      (await httpsPeer(info.port, "/json", { servername: "localhost" })).commonName,
      "localhost",
    );
    assert.equal(
      addon.reloadSniCertificate(
        info.server,
        "api.example.test",
        WILDCARD_TLS_OPTIONS.cert,
        WILDCARD_TLS_OPTIONS.key,
      ),
      true,
    );
    assert.equal(
      (
        await httpsPeer(info.port, "/json", {
          servername: "api.example.test",
        })
      ).commonName,
      "*.example.test",
    );
    assert.equal(addon.setOcspResponse(info.server, Buffer.from("new-ocsp")), true);
    assert.equal(addon.clearOcspResponse(info.server), true);
    assert.equal(addon.removeSniCertificate(info.server, "*.example.test"), true);
    assert.equal(
      (
        await httpsPeer(info.port, "/json", {
          servername: "other.example.test",
        })
      ).commonName,
      "localhost",
    );
  } finally {
    await addon.close(info.server);
    await server.close();
    rmSync(directory, { recursive: true, force: true });
  }
});

test("native addon requires client certificates for mTLS", { timeout: 120_000 }, async () => {
  const { path, directory } = buildAddon();
  const addon = require(path);
  const server = createServer();
  server.get("/json", () => json({ ok: true }));
  const dispatch = server.createNativeDispatcher({ scheme: "https" });
  const info = addon.listen("127.0.0.1", 0, dispatch, {
    timeout: 30_000,
    ...TLS_OPTIONS,
    clientCa: TLS_OPTIONS.cert,
  });
  try {
    await assert.rejects(
      httpsPeer(info.port, "/json", { servername: "localhost" }),
    );
    const response = await httpsPeer(info.port, "/json", {
      servername: "localhost",
      ...CLIENT_TLS_OPTIONS,
    });
    assert.equal(response.status, 200);
    assert.deepEqual(JSON.parse(response.body), { ok: true });

    const withoutTls = createServer();
    withoutTls.get("/json", () => json({ ok: true }));
    const withoutTlsDispatch = withoutTls.createNativeDispatcher();
    assert.throws(
      () =>
        addon.listen("127.0.0.1", 0, withoutTlsDispatch, {
          clientCa: TLS_OPTIONS.cert,
        }),
      /native TLS options require cert and key/,
    );
    await withoutTls.close();
  } finally {
    await addon.close(info.server);
    await server.close();
    rmSync(directory, { recursive: true, force: true });
  }
});

test("native addon carries request and response trailers", { timeout: 120_000 }, async () => {
  const { path, directory } = buildAddon();
  const addon = require(path);
  const server = createServer();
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
  const dispatch = server.createNativeDispatcher();
  const info = addon.listen("127.0.0.1", 0, dispatch, { timeout: 30_000 });
  try {
    const response = await new Promise((resolve, reject) => {
      const request = http.request(
        {
          host: "127.0.0.1",
          port: info.port,
          path: "/trailers",
          method: "POST",
          headers: { "content-type": "text/plain" },
          agent: false,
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
      request.write("payload");
      request.addTrailers({ "x-request-trailer": "received" });
      request.end();
    });
    assert.equal(response.status, 200);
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
          agent: false,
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
  } finally {
    await addon.close(info.server);
    await server.close();
    rmSync(directory, { recursive: true, force: true });
  }
});

test("native addon staples a valid OCSP response", { timeout: 120_000 }, async (context) => {
  const { path, directory } = buildAddon();
  const addon = require(path);
  const certPath = fileURLToPath(
    new URL("./fixtures/localhost-cert.pem", import.meta.url),
  );
  const ocsp = readFileSync(
    new URL("./fixtures/localhost-ocsp.der", import.meta.url),
  );
  const server = createServer();
  server.get("/json", () => json({ ok: true }));
  const dispatch = server.createNativeDispatcher({ scheme: "https" });
  const info = addon.listen("127.0.0.1", 0, dispatch, {
    timeout: 30_000,
    ...TLS_OPTIONS,
    ocsp,
  });
  try {
    const result = await new Promise((resolve, reject) => {
      const child = spawn(
        "openssl",
        [
          "s_client",
          "-connect",
          `127.0.0.1:${info.port}`,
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
      child.on("close", (code) => {
        resolve({ code, stdout, stderr });
      });
      child.stdin.end(
        "GET /json HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
      );
    });
    if (result.code === 127 || /ENOENT/.test(result.stderr)) {
      context.skip("openssl s_client is not available");
      return;
    }
    assert.equal(result.code, 0);
    assert.match(result.stdout, /OCSP Response Status: successful \(0x0\)/);
    assert.match(result.stdout, /Cert Status: good/);
  } finally {
    await addon.close(info.server);
    await server.close();
    rmSync(directory, { recursive: true, force: true });
  }
});

test("native addon carries HTTP/2 request and response trailers", { timeout: 120_000 }, async () => {
  const { path, directory } = buildAddon();
  const addon = require(path);
  const server = createServer();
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
  const dispatch = server.createNativeDispatcher();
  const info = addon.listen("127.0.0.1", 0, dispatch, {
    timeout: 30_000,
    http2: true,
  });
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
  } finally {
    client.close();
    await addon.close(info.server);
    await server.close();
    rmSync(directory, { recursive: true, force: true });
  }
});
