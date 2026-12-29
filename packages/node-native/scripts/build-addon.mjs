import { spawnSync } from "node:child_process";
import { copyFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const packageRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repoRoot = resolve(packageRoot, "..", "..");
const build = spawnSync(
  "cargo",
  ["build", "-p", "keldstone-node-native", "--release"],
  { cwd: repoRoot, encoding: "utf8", stdio: "inherit" },
);
if (build.status !== 0) {
  process.exit(build.status ?? 1);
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
  "release",
  `${prefix}keldstone_node_native.${extension}`,
);
const destination = join(packageRoot, "keldstone_node_native.node");
copyFileSync(source, destination);
console.log(`Copied ${destination}`);
