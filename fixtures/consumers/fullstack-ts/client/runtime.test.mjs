import test from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";

function startFixtureServer() {
  const binary = process.env.KELDSTONE_CONSUMER_SERVER;
  assert.ok(
    binary,
    "KELDSTONE_CONSUMER_SERVER must point at the built fullstack-ts-consumer binary",
  );
  const child = spawn(binary, [], {
    env: { ...process.env, KELDSTONE_ADDR: "127.0.0.1:0" },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stderr = "";
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
  });
  let stdout = "";
  const ready = new Promise((resolveReady, rejectReady) => {
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      rejectReady(
        new Error(
          `fixture server did not become ready:\n${stderr}\nstdout:\n${stdout}`,
        ),
      );
    }, 15_000);
    const lines = createInterface({ input: child.stdout });
    lines.on("line", (line) => {
      stdout += `${line}\n`;
      const match = /^listening on (http:\/\/\S+)$/.exec(line.trim());
      if (match) {
        clearTimeout(timer);
        lines.close();
        resolveReady({ child, baseUrl: match[1] });
      }
    });
    child.once("error", (error) => {
      clearTimeout(timer);
      lines.close();
      rejectReady(error);
    });
    child.once("exit", (code, signal) => {
      clearTimeout(timer);
      lines.close();
      rejectReady(
        new Error(
          `fixture server exited before readiness (${code ?? signal}):\n${stderr}`,
        ),
      );
    });
  });
  return ready;
}

test(
  "generated TypeScript client calls the Rust consumer API",
  { timeout: 60_000 },
  async () => {
    const { child, baseUrl } = await startFixtureServer();
    try {
      const generated = await import(
        new URL("./out/api-client.js", import.meta.url).href
      );
      const client = generated.createClient({ baseUrl });

      const seeded = await client.getWidget({ id: 1, verbose: true });
      assert.equal(seeded.id, 1);
      assert.equal(seeded.name, "Seeded widget");
      assert.deepEqual(seeded.tags, ["seed"]);
      assert.equal(seeded.status, "active");

      const created = await client.createWidget({
        draft: { name: "Runtime widget", tags: ["a", "b"] },
      });
      assert.equal(created.name, "Runtime widget");
      assert.deepEqual(created.tags, ["a", "b"]);
      assert.equal(created.status, "active");
      assert.notEqual(created.id, seeded.id);

      const fetched = await client.getWidget({ id: created.id });
      assert.deepEqual(fetched, created);

      assert.equal(await client.deleteWidget({ id: created.id }), undefined);
      await assert.rejects(client.getWidget({ id: created.id }), (error) => {
        assert.ok(error instanceof generated.KeldstoneError);
        assert.equal(error.status, 404);
        assert.equal(error.problem.title, "Not Found");
        return true;
      });

      await assert.rejects(
        client.createWidget({ draft: { name: "" } }),
        (error) => error instanceof generated.KeldstoneError && error.status === 400,
      );
    } finally {
      if (child.exitCode === null) {
        child.kill("SIGTERM");
        await Promise.race([
          once(child, "exit"),
          new Promise((resolveDelay) => setTimeout(resolveDelay, 3_000)),
        ]);
        if (child.exitCode === null) {
          child.kill("SIGKILL");
        }
      }
    }
  },
);
