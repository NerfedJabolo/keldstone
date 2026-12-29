// Build the 0.5 native-engine transport spike addon for Node.

import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDirectory = dirname(fileURLToPath(import.meta.url));
const repositoryRoot = resolve(scriptDirectory, "..", "..");

const build = spawnSync(
  "cargo",
  ["build", "-p", "keldstone-node-native", "--release"],
  { cwd: repositoryRoot, stdio: "inherit" },
);
if (build.error) {
  throw build.error;
}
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
const targetDirectory = process.env.CARGO_TARGET_DIR
  ? resolve(repositoryRoot, process.env.CARGO_TARGET_DIR)
  : join(repositoryRoot, "target");
const source = join(
  targetDirectory,
  "release",
  `${prefix}keldstone_node_native.${extension}`,
);
const destination = join(
  scriptDirectory,
  ".native",
  "keldstone_node_native.node",
);
mkdirSync(dirname(destination), { recursive: true });
copyFileSync(source, destination);
