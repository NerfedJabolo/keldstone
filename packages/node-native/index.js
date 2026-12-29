import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const packageRoot = dirname(fileURLToPath(import.meta.url));

function normalizeOptions(options) {
  if (options === undefined) {
    return {};
  }
  if (typeof options === "string") {
    return { path: options };
  }
  if (typeof options !== "object" || options === null || Array.isArray(options)) {
    throw new TypeError("native addon options must be a path or an object");
  }
  if (options.path !== undefined && typeof options.path !== "string") {
    throw new TypeError("native addon path must be a string");
  }
  return options;
}

function platformPackageNames() {
  const tag = `${process.platform}-${process.arch}`;
  const names = [`keldstone-node-native-${tag}`];
  if (process.platform === "linux") {
    names.push(`${names[0]}-gnu`, `${names[0]}-musl`);
  }
  return names;
}

function platformPackageBinary(name) {
  try {
    const entry = require.resolve(name);
    return join(dirname(entry), "keldstone_node_native.node");
  } catch {
    return undefined;
  }
}

/**
 * Resolve the native addon binary without loading it.
 *
 * Resolution order: explicit path, `KELDSTONE_NODE_NATIVE_ADDON`, a binary
 * bundled next to this package, then an installed platform package.
 */
export function resolveNativeAddonPath(options = {}) {
  const normalized = normalizeOptions(options);
  const candidates = [];
  if (normalized.path !== undefined) {
    candidates.push(resolve(normalized.path));
  }
  const environment =
    normalized.env === undefined ? process.env : normalized.env;
  if (environment.KELDSTONE_NODE_NATIVE_ADDON) {
    candidates.push(resolve(environment.KELDSTONE_NODE_NATIVE_ADDON));
  }
  candidates.push(join(packageRoot, "keldstone_node_native.node"));
  for (const name of platformPackageNames()) {
    const binary = platformPackageBinary(name);
    if (binary !== undefined) {
      candidates.push(binary);
    }
  }
  for (const candidate of candidates) {
    if (existsSync(candidate)) {
      return candidate;
    }
  }
  throw new Error(
    "Keldstone native-engine addon was not found. Install a matching " +
      "keldstone-node-native platform package, set KELDSTONE_NODE_NATIVE_ADDON, " +
      "or build it with `pnpm --filter keldstone-node-native build:addon`.",
  );
}

/** Load the optional native transport addon. */
export function loadNativeAddon(options = {}) {
  return require(resolveNativeAddonPath(options));
}

export const nativePackageRoot = packageRoot;
