import test from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync, rmSync } from "node:fs";
import { createInterface } from "node:readline";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import { complexManifest } from "../fixtures.mjs";
import { runContractCases } from "../contract_cases_runner.mjs";
import { compileGenerated, packageRoot } from "../helpers.mjs";
import { generateClient } from "../../dist/generate.js";

const repoRoot = resolve(packageRoot, "..", "..");

test(
  "a generated TypeScript client calls the real Rust contract server",
  { timeout: 180_000 },
  async () => {
    const build = spawnSync(
      "cargo",
      ["build", "-p", "rustify-framework", "--example", "contract_api"],
      { cwd: repoRoot, encoding: "utf8" },
    );
    assert.equal(
      build.status,
      0,
      `cargo build failed:\n${build.stdout}\n${build.stderr}`,
    );

    const targetRoot = resolve(
      repoRoot,
      process.env.CARGO_TARGET_DIR ?? "target",
    );
    const binary = join(
      targetRoot,
      "debug",
      "examples",
      process.platform === "win32" ? "contract_api.exe" : "contract_api",
    );
    assert.ok(existsSync(binary), `missing example binary ${binary}`);

    const manifestResult = spawnSync(binary, ["manifest"], {
      cwd: repoRoot,
      encoding: "utf8",
      maxBuffer: 4 * 1024 * 1024,
    });
    assert.equal(
      manifestResult.status,
      0,
      `manifest command failed:\n${manifestResult.stderr}`,
    );
    const manifest = JSON.parse(manifestResult.stdout);
    assert.deepEqual(
      manifest,
      complexManifest,
      "the checked-in TypeScript fixture must match the Rust manifest",
    );

    const manifestV2Result = spawnSync(binary, ["manifest-v2"], {
      cwd: repoRoot,
      encoding: "utf8",
      maxBuffer: 4 * 1024 * 1024,
    });
    assert.equal(
      manifestV2Result.status,
      0,
      `manifest-v2 command failed:\n${manifestV2Result.stderr}`,
    );
    const manifestV2 = JSON.parse(manifestV2Result.stdout);
    assert.equal(manifestV2.version, 2);
    assert.ok(
      manifestV2.routes.every(
        (route) =>
          Array.isArray(route.input.headers) &&
          Array.isArray(route.input.cookies),
      ),
    );

    const { directory, clientJs } = compileGenerated(generateClient(manifest));
    const v2Generated = compileGenerated(generateClient(manifestV2));
    const server = spawn(binary, ["serve", "127.0.0.1:0"], {
      cwd: repoRoot,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stderr = "";
    server.stderr.setEncoding("utf8");
    server.stderr.on("data", (chunk) => {
      stderr += chunk;
    });

    try {
      const baseUrl = await new Promise((resolveReady, rejectReady) => {
        const lines = createInterface({ input: server.stdout });
        const timer = setTimeout(() => {
          rejectReady(
            new Error(`server did not become ready:\n${stderr}`),
          );
        }, 10_000);
        lines.on("line", (line) => {
          const match = /^listening on (http:\/\/\S+)$/.exec(line.trim());
          if (match) {
            clearTimeout(timer);
            lines.close();
            resolveReady(match[1]);
          }
        });
        server.once("exit", (code, signal) => {
          clearTimeout(timer);
          lines.close();
          rejectReady(
            new Error(
              `server exited before readiness (${code ?? signal}):\n${stderr}`,
            ),
          );
        });
        server.once("error", (error) => {
          clearTimeout(timer);
          lines.close();
          rejectReady(error);
        });
      });

      const generated = await import(pathToFileURL(clientJs).href);
      const client = generated.createClient({ baseUrl });
      const generatedV2 = await import(
        pathToFileURL(v2Generated.clientJs).href
      );
      const clientV2 = generatedV2.createClient({ baseUrl });

      assert.deepEqual(
        await client.getUser({ id: 1, tags: ["a", "b"], verbose: true }),
        {
          email: null,
          id: 1,
          metadata: { source: "rustify" },
          name: "Ada",
          roles: ["Admin"],
          status: { kind: "active", since: 2020 },
        },
      );

      assert.deepEqual(
        await client.createUser({
          draft: { name: "Grace", email: "grace@example.com" },
        }),
        { id: 2, name: "Grace" },
      );

      assert.deepEqual(await client.getUser({ id: 2 }), {
        email: "grace@example.com",
        id: 2,
        metadata: {},
        name: "Grace",
        roles: ["Member"],
        status: { kind: "active", since: 2024 },
      });

      assert.equal(await client.deleteUser({ id: 2 }), undefined);
      await assert.rejects(
        client.getUser({ id: 2 }),
        (error) => {
          assert.ok(error instanceof generated.RustifyError);
          assert.equal(error.status, 404);
          assert.equal(error.problem.title, "Not Found");
          assert.equal(error.problem.detail, "user does not exist");
          return true;
        },
      );
      assert.equal(await client.getEmpty(), undefined);
      assert.equal(await clientV2.getEmpty(), undefined);
      assert.deepEqual(await clientV2.getUser({ id: 1 }), {
        email: null,
        id: 1,
        metadata: { source: "rustify" },
        name: "Ada",
        roles: ["Admin"],
        status: { kind: "active", since: 2020 },
      });

      await assert.rejects(
        client.getUser({ id: 0 }),
        (error) => error instanceof generated.RustifyError && error.status === 404,
      );
      await runContractCases(baseUrl);
    } finally {
      if (server.exitCode === null) {
        server.kill("SIGTERM");
        await Promise.race([
          once(server, "exit"),
          new Promise((resolveDelay) => setTimeout(resolveDelay, 3_000)),
        ]);
        if (server.exitCode === null) {
          server.kill("SIGKILL");
        }
      }
      rmSync(directory, { recursive: true, force: true });
      rmSync(v2Generated.directory, { recursive: true, force: true });
    }
  },
);
