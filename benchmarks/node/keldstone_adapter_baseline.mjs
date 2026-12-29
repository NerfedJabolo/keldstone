// TypeScript-adapter reference server for the M5 Fastify parity gate.
//
// Handlers are asynchronous by default, matching the Fastify baseline. Set
// KELDSTONE_NODE_ASYNC_HANDLERS=0 to measure the synchronous handler fast path.

import { Buffer } from "node:buffer";
import { readFileSync } from "node:fs";

import { createServer, json, raw } from "../../packages/node/dist/index.js";

const STATIC_BODY = Buffer.from("hello from keldstone\n");
const JSON_BODY = Buffer.from('{"message":"hello","items":[1,2,3]}');
const EMPTY_BODY = Buffer.alloc(0);
const ECHO_CONTENT_TYPE = "application/octet-stream";
const DEFAULT_ADDR = "127.0.0.1:3004";
const ASYNC_HANDLERS = process.env.KELDSTONE_NODE_ASYNC_HANDLERS !== "0";
const TRANSPORT = process.env.KELDSTONE_NODE_TRANSPORT ?? "http";

function parseAddress(raw) {
  if (raw.startsWith("[")) {
    const closing = raw.indexOf("]");
    if (closing === -1 || raw[closing + 1] !== ":") {
      throw new Error(`invalid address: ${raw}`);
    }
    return {
      host: raw.slice(1, closing),
      port: Number(raw.slice(closing + 2)),
    };
  }
  const separator = raw.lastIndexOf(":");
  if (separator === -1) {
    throw new Error(`invalid address: ${raw}`);
  }
  return {
    host: raw.slice(0, separator),
    port: Number(raw.slice(separator + 1)),
  };
}

function handler(implementation) {
  return ASYNC_HANDLERS
    ? async (ctx) => implementation(ctx)
    : (ctx) => implementation(ctx);
}

const STATIC_RESPONSE = raw(STATIC_BODY, {
  headers: { "content-type": "text/plain; charset=utf-8" },
});
const JSON_RESPONSE = raw(JSON_BODY, {
  headers: { "content-type": "application/json" },
});

const serverOptions = { requestTimeoutMs: 30_000 };
if (TRANSPORT === "https" || TRANSPORT === "http2") {
  const keyPath = process.env.KELDSTONE_BENCH_TLS_KEY;
  const certPath = process.env.KELDSTONE_BENCH_TLS_CERT;
  if (!keyPath || !certPath) {
    throw new Error(
      "KELDSTONE_BENCH_TLS_KEY and KELDSTONE_BENCH_TLS_CERT are required for HTTPS/HTTP2 baselines",
    );
  }
  serverOptions.https = {
    key: readFileSync(keyPath),
    cert: readFileSync(certPath),
  };
}
if (TRANSPORT === "http2" || TRANSPORT === "h2c") {
  serverOptions.http2 = true;
}
if (!["http", "https", "http2", "h2c"].includes(TRANSPORT)) {
  throw new Error(`invalid KELDSTONE_NODE_TRANSPORT=${TRANSPORT}`);
}
const server = createServer(serverOptions);

server.get(
  "/static",
  handler(() => STATIC_RESPONSE),
);
server.get(
  "/json",
  handler(() => JSON_RESPONSE),
);
server.get(
  "/users/{id}",
  handler((ctx) => json({ id: ctx.params.id })),
);
server.post(
  "/echo",
  handler((ctx) =>
    raw(ctx.body ?? EMPTY_BODY, {
      headers: { "content-type": ECHO_CONTENT_TYPE },
    }),
  ),
);

const rawAddress = process.argv[2] ?? DEFAULT_ADDR;
const { host, port } = parseAddress(rawAddress);
const info = await server.listen({ host, port });
console.log(
  `keldstone-adapter-baseline listening on ${info.address} (${TRANSPORT}; ${ASYNC_HANDLERS ? "async" : "sync"} handlers)`,
);
