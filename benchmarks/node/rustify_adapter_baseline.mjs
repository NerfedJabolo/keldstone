// TypeScript-adapter reference server for the M5 Fastify parity gate.
//
// Handlers are asynchronous by default, matching the Fastify baseline. Set
// RUSTIFY_NODE_ASYNC_HANDLERS=0 to measure the synchronous handler fast path.

import { Buffer } from "node:buffer";

import { createServer, json, raw } from "../../packages/node/dist/index.js";

const STATIC_BODY = Buffer.from("hello from rustify\n");
const JSON_BODY = Buffer.from('{"message":"hello","items":[1,2,3]}');
const EMPTY_BODY = Buffer.alloc(0);
const ECHO_CONTENT_TYPE = "application/octet-stream";
const DEFAULT_ADDR = "127.0.0.1:3004";
const ASYNC_HANDLERS = process.env.RUSTIFY_NODE_ASYNC_HANDLERS !== "0";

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

const server = createServer({ requestTimeoutMs: 30_000 });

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
  `rustify-adapter-baseline listening on ${info.address} (${ASYNC_HANDLERS ? "async" : "sync"} handlers)`,
);
