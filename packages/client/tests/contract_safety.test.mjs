import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, rmSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { compileGenerated } from "./helpers.mjs";
import { generateClient } from "../dist/generate.js";

const fixturePath = fileURLToPath(
  new URL(
    "../../../crates/keldstone-docs-examples/tests/contract_safety/typescript-fixtures.json",
    import.meta.url,
  ),
);
const bundle = JSON.parse(readFileSync(fixturePath, "utf8"));

function apiClientMethods(code) {
  const interfaceBody = code.match(
    /export interface ApiClient \{([\s\S]*?)\n\}/,
  );
  assert.ok(interfaceBody, "generated client has an ApiClient interface");
  return [...interfaceBody[1].matchAll(/^  ([A-Za-z_$][A-Za-z0-9_$]*)\(/gm)]
    .map((match) => match[1])
    .sort();
}

test("generated TypeScript accepts every checked-in contract-safety manifest", () => {
  assert.equal(bundle.schemaVersion, 1);
  assert.ok(Array.isArray(bundle.entries));

  const versions = new Set();
  for (const entry of bundle.entries) {
    assert.ok(entry.id && entry.fixture);
    assert.ok(
      entry.manifestVersion >= 2 && entry.manifestVersion <= 6,
      `unsupported fixture manifest version ${entry.manifestVersion}`,
    );
    versions.add(entry.manifestVersion);
    if (entry.manifestJson === null) {
      assert.equal(typeof entry.manifestError, "string", entry.id);
      assert.ok(entry.manifestError.length > 0, entry.id);
      assert.equal(typeof entry.gapReason, "string", entry.id);
      assert.ok(entry.gapReason.length > 0, entry.id);
      assert.deepEqual(entry.expectedOperations, [], entry.id);
      continue;
    }

    assert.equal(entry.gapReason, null, entry.id);
    const manifest = JSON.parse(entry.manifestJson);
    assert.equal(manifest.version, entry.manifestVersion, entry.id);
    const code = generateClient(manifest);
    assert.match(
      code,
      new RegExp(`// version ${entry.manifestVersion}\\. Do not edit it by hand\\.`),
      entry.id,
    );
    const expected = [...entry.expectedOperations].sort();
    assert.equal(new Set(expected).size, expected.length, entry.id);
    assert.deepEqual(apiClientMethods(code), expected, entry.id);
  }

  for (const version of [2, 3, 4, 5, 6]) {
    assert.ok(versions.has(version), `no fixture covers manifest v${version}`);
  }
  assert.ok(
    bundle.entries.some(
      (entry) => entry.fixture === "combined-app" && entry.manifestVersion === 6,
    ),
    "missing combined-app manifest v6",
  );
  assert.ok(
    bundle.entries.some((entry) => entry.manifestJson === null),
    "manifest-export gaps must be recorded explicitly",
  );
});

test("the combined contract-safety TypeScript client typechecks", () => {
  const entry = bundle.entries.find(
    (candidate) =>
      candidate.fixture === "combined-app" &&
      candidate.manifestVersion === 6,
  );
  assert.ok(entry && entry.manifestJson !== null);
  const consumer = [
    'import { createClient } from "./client.js";',
    'const client = createClient({ baseUrl: "http://example.test" });',
    "void client;",
    "",
  ].join("\n");
  const { directory } = compileGenerated(
    generateClient(JSON.parse(entry.manifestJson)),
    consumer,
  );
  try {
    assert.ok(directory);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});
