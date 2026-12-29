// Experimental native-bridge server measured during the M5 Node adapter gate.
//
// This script intentionally uses the raw N-API binding and returns prebuilt
// response objects on GET routes. It measures the bridge handoff and Rust
// HTTP path before TypeScript wrapper work. The shipped adapter uses the
// Node-native fallback after this bridge missed the performance gate.

import { createRequire } from "node:module";
import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const repositoryRoot = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
);
const addonPath =
  process.env.KELDSTONE_NODE_ADDON ??
  join(repositoryRoot, "benchmarks", "node", ".bridge", "keldstone_node.node");
if (!existsSync(addonPath)) {
  throw new Error(
    `missing Keldstone bridge addon at ${addonPath}; run node benchmarks/node/build-bridge-addon.mjs`,
  );
}
const native = require(addonPath);

const STATIC_BODY = Buffer.from("hello from keldstone\n");
const JSON_BODY = Buffer.from('{"message":"hello","items":[1,2,3]}');
const ECHO_CONTENT_TYPE = "application/octet-stream";
const DEFAULT_ADDR = "127.0.0.1:3004";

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

const STATIC_HEADERS = [
  { name: "content-type", value: "text/plain; charset=utf-8" },
];
const JSON_HEADERS = [{ name: "content-type", value: "application/json" }];
const ECHO_HEADERS = [{ name: "content-type", value: ECHO_CONTENT_TYPE }];

const STATIC_RESPONSE = {
  status: 200,
  headers: STATIC_HEADERS,
  body: STATIC_BODY,
};
const JSON_RESPONSE = {
  status: 200,
  headers: JSON_HEADERS,
  body: JSON_BODY,
};
const ASYNC_HANDOFF = process.env.KELDSTONE_NODE_ASYNC_HANDOFF === "1";

const routes = [
  { method: "GET", path: "/static" },
  { method: "GET", path: "/json" },
  { method: "GET", path: "/users/{id}" },
  { method: "POST", path: "/echo" },
];

function responseFor(request) {
  switch (request.route) {
    case 0:
      return STATIC_RESPONSE;
    case 1:
      return JSON_RESPONSE;
    case 2:
      return {
        status: 200,
        headers: JSON_HEADERS,
        body: Buffer.from(`{"id":"${request.params[0]}"}`),
      };
    case 3:
      return {
        status: 200,
        headers: ECHO_HEADERS,
        body: request.body ?? Buffer.alloc(0),
      };
    default:
      return {
        status: 404,
        headers: JSON_HEADERS,
        body: Buffer.from('{"error":"not found"}'),
      };
  }
}

function dispatch(request) {
  if (request.cancel) {
    return undefined;
  }
  const response = responseFor(request);
  if (!ASYNC_HANDOFF) {
    return response;
  }
  return Promise.resolve(response);
}

const rawAddress = process.argv[2] ?? DEFAULT_ADDR;
const { host, port } = parseAddress(rawAddress);
const info = native.listen(host, port, routes, dispatch, { timeout: 30_000 });
console.log(`keldstone-node-baseline listening on ${info.address}`);
