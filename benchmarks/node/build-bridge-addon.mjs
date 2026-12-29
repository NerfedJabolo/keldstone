// Build the experimental N-API bridge used by the M5 bridge spike. The
// shipped Node adapter is Node-native; this addon is only benchmark evidence.

import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDirectory = dirname(fileURLToPath(import.meta.url));
const repositoryRoot = resolve(scriptDirectory, "..", "..");

const build = spawnSync(
  "cargo",
  ["build", "-p", "keldstone-node", "--release"],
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
  `${prefix}keldstone_node.${extension}`,
);
const destination = join(scriptDirectory, ".bridge", "keldstone_node.node");

mkdirSync(dirname(destination), { recursive: true });
copyFileSync(source, destination);
