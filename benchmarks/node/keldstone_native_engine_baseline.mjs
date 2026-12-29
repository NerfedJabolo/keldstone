// Native-engine transport reference server for the 0.5 transport spike.
//
// The same TypeScript application routes run behind the Rust N-API listener.
// Set KELDSTONE_NODE_NATIVE_ADDON to a built addon path or run
// `node benchmarks/node/build-native-engine-addon.mjs`.

import { Buffer } from "node:buffer";
import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { createServer, json, raw } from "../../packages/node/dist/index.js";

const require = createRequire(import.meta.url);
const repositoryRoot = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
);
const addonPath =
  process.env.KELDSTONE_NODE_NATIVE_ADDON ??
  join(repositoryRoot, "benchmarks", "node", ".native", "keldstone_node_native.node");
if (!existsSync(addonPath)) {
  throw new Error(
    `missing native-engine addon at ${addonPath}; run node benchmarks/node/build-native-engine-addon.mjs`,
  );
}
const native = require(addonPath);

const STATIC_BODY = Buffer.from("hello from keldstone\n");
const JSON_BODY = Buffer.from('{"message":"hello","items":[1,2,3]}');
const ECHO_CONTENT_TYPE = "application/octet-stream";
const DEFAULT_ADDR = "127.0.0.1:3007";
const ASYNC_HANDLERS = process.env.KELDSTONE_NODE_ASYNC_HANDLERS !== "0";

function parseAddress(rawAddress) {
  if (rawAddress.startsWith("[")) {
    const closing = rawAddress.indexOf("]");
    if (closing === -1 || rawAddress[closing + 1] !== ":") {
      throw new Error(`invalid address: ${rawAddress}`);
    }
    return {
      host: rawAddress.slice(1, closing),
      port: Number(rawAddress.slice(closing + 2)),
    };
  }
  const separator = rawAddress.lastIndexOf(":");
  if (separator === -1) {
    throw new Error(`invalid address: ${rawAddress}`);
  }
  return {
    host: rawAddress.slice(0, separator),
    port: Number(rawAddress.slice(separator + 1)),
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
    raw(ctx.body ?? Buffer.alloc(0), {
      headers: { "content-type": ECHO_CONTENT_TYPE },
    }),
  ),
);

const rawAddress = process.argv[2] ?? DEFAULT_ADDR;
const { host, port } = parseAddress(rawAddress);
const dispatch = server.createNativeDispatcher();
const info = native.listen(host, port, dispatch, { timeout: 30_000 });
console.log(
  `keldstone-native-engine-baseline listening on ${info.address} (${ASYNC_HANDLERS ? "async" : "sync"} handlers)`,
);
const shutdown = () => {
  void native
    .close(info.server)
    .catch(() => undefined)
    .finally(() => server.close().finally(() => process.exit(0)));
};
process.once("SIGTERM", shutdown);
process.once("SIGINT", shutdown);
