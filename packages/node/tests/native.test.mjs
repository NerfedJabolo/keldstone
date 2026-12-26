import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { createServer, json, stream, text, withHeaders } from "../dist/index.js";

const packageRoot = fileURLToPath(new URL("..", import.meta.url));
const repoRoot = resolve(packageRoot, "..", "..");
const require = createRequire(import.meta.url);

function buildAddon() {
  const build = spawnSync(
    "cargo",
    ["build", "-p", "rustify-node-native"],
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
    `${prefix}rustify_node_native.${extension}`,
  );
  const directory = join(packageRoot, ".native-test");
  mkdirSync(directory, { recursive: true });
  const path = join(directory, "rustify_node_native.node");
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
