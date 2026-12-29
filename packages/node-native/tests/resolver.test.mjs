import test from "node:test";
import assert from "node:assert/strict";
import {
  copyFileSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import {
  loadNativeAddon,
  nativePackageRoot,
  resolveNativeAddonPath,
} from "../index.js";

test("resolves explicit and environment addon paths", () => {
  const directory = mkdtempSync(join(tmpdir(), "keldstone-native-resolver-"));
  const addon = join(directory, "custom.node");
  writeFileSync(addon, "placeholder");
  try {
    assert.equal(resolveNativeAddonPath({ path: addon }), addon);
    assert.equal(resolveNativeAddonPath(addon), addon);
    assert.equal(
      resolveNativeAddonPath({ env: { KELDSTONE_NODE_NATIVE_ADDON: addon } }),
      addon,
    );
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("reports a helpful error when no addon is available", () => {
  const missing = join(nativePackageRoot, "does-not-exist.node");
  assert.throws(
    () => resolveNativeAddonPath({ path: missing }),
    /Keldstone native-engine addon was not found/,
  );
});

test("loads a locally built addon when one is present", (context) => {
  const extension =
    process.platform === "win32"
      ? "dll"
      : process.platform === "darwin"
        ? "dylib"
        : "so";
  const prefix = process.platform === "win32" ? "" : "lib";
  const candidate = resolve(
    dirname(fileURLToPath(import.meta.url)),
    "..",
    "..",
    "..",
    "target",
    "debug",
    `${prefix}keldstone_node_native.${extension}`,
  );
  if (!existsSync(candidate)) {
    context.skip("native addon debug build is not present");
    return;
  }
  const directory = mkdtempSync(join(tmpdir(), "keldstone-native-load-"));
  const copy = join(directory, "keldstone_node_native.node");
  copyFileSync(candidate, copy);
  try {
    const addon = loadNativeAddon(copy);
    assert.equal(typeof addon.listen, "function");
    assert.equal(typeof addon.close, "function");
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});
