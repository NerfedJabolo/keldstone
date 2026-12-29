// Compare valid-traffic semantics between hyper and the in-house engine.
//
// Start from the repository root after building the benchmark binaries:
//   cargo build --release -p keldstone-benchmarks
//   node benchmarks/scripts/differential.mjs
//
// Both servers expose the same fixture routes. Date and connection-management
// headers are intentionally excluded from the comparison; status, body, and
// representation metadata must match.

import { spawn } from "node:child_process";
import http from "node:http";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const hyperAddr = process.env.DIFF_HYPER_ADDR ?? "127.0.0.1:3031";
const keldstoneAddr = process.env.DIFF_KELDSTONE_ADDR ?? "127.0.0.1:3032";

function portOf(addr) {
  return Number(addr.slice(addr.lastIndexOf(":") + 1));
}

const children = [];
function cleanup() {
  for (const child of children) {
    try {
      child.kill("SIGTERM");
    } catch {
      // Already gone.
    }
  }
}
process.on("exit", cleanup);
process.on("SIGINT", () => {
  cleanup();
  process.exit(130);
});

function start(binary, addr) {
  const child = spawn(path.join(root, "target/release", binary), [addr], {
    stdio: "ignore",
  });
  children.push(child);
  return child;
}

function request(port, options) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        host: "127.0.0.1",
        port,
        method: options.method ?? "GET",
        path: options.path ?? "/",
        headers: options.headers ?? {},
        agent: false,
      },
      (res) => {
        const chunks = [];
        res.on("data", (chunk) => chunks.push(chunk));
        res.on("end", () => {
          resolve({
            status: res.statusCode,
            headers: res.headers,
            body: Buffer.concat(chunks),
          });
        });
      },
    );
    req.on("error", reject);
    if (options.body !== undefined) {
      req.write(options.body);
    }
    for (const chunk of options.chunks ?? []) {
      req.write(chunk);
    }
    req.end();
  });
}

async function waitReady(port) {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    try {
      await request(port, { path: "/static" });
      return;
    } catch {
      await delay(50);
    }
  }
  throw new Error(`server on port ${port} did not become ready`);
}

function normalize(response) {
  return {
    status: response.status,
    headers: {
      "content-type": response.headers["content-type"] ?? null,
      "content-length": response.headers["content-length"] ?? null,
      "transfer-encoding": response.headers["transfer-encoding"] ?? null,
    },
    body: response.body.toString("base64"),
  };
}

const cases = [
  { name: "GET /static", options: { path: "/static" } },
  { name: "GET /static?query", options: { path: "/static?x=1" } },
  { name: "HEAD /static", options: { method: "HEAD", path: "/static" } },
  { name: "GET /json", options: { path: "/json" } },
  { name: "GET /users/42", options: { path: "/users/42" } },
  { name: "GET /users/bad$id (404)", options: { path: "/users/bad$id" } },
  { name: "GET unknown path (404)", options: { path: "/missing" } },
  {
    name: "POST /echo 1 KiB",
    options: {
      method: "POST",
      path: "/echo",
      headers: {
        "content-type": "application/octet-stream",
        "content-length": "1024",
      },
      body: Buffer.alloc(1024, 0x61),
    },
  },
  {
    name: "POST /echo 64 KiB",
    options: {
      method: "POST",
      path: "/echo",
      headers: {
        "content-type": "application/octet-stream",
        "content-length": "65536",
      },
      body: Buffer.alloc(65536, 0x62),
    },
  },
  {
    name: "POST /echo chunked request",
    options: {
      method: "POST",
      path: "/echo",
      headers: {
        "content-type": "application/octet-stream",
        "transfer-encoding": "chunked",
      },
      chunks: [Buffer.from("hello "), Buffer.from("world")],
    },
  },
];

try {
  start("hyper-baseline", hyperAddr);
  start("keldstone-engine-baseline", keldstoneAddr);
  await Promise.all([waitReady(portOf(hyperAddr)), waitReady(portOf(keldstoneAddr))]);

  let failures = 0;
  for (const testCase of cases) {
    const [hyper, keldstone] = await Promise.all([
      request(portOf(hyperAddr), testCase.options),
      request(portOf(keldstoneAddr), testCase.options),
    ]);
    const left = normalize(hyper);
    const right = normalize(keldstone);
    if (JSON.stringify(left) === JSON.stringify(right)) {
      console.log(`ok   ${testCase.name}`);
    } else {
      failures += 1;
      console.log(`FAIL ${testCase.name}`);
      console.log("  hyper:  ", JSON.stringify(left));
      console.log("  keldstone:", JSON.stringify(right));
    }
  }

  console.log(
    `\n${cases.length - failures}/${cases.length} differential cases matched`,
  );
  process.exitCode = failures === 0 ? 0 : 1;
} finally {
  cleanup();
}

