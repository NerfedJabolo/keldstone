// Refresh the State column of docs/http11-requirements.md from test names.
//
// A requirement is covered when at least one test function starts with its
// snake_case ID (`H1-BODY-003` -> `h1_body_003_*`). Explicit states can be
// pinned below when a row is intentionally not fully covered.

import { readFile, readdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const matrixPath = path.join(root, "docs/http11-requirements.md");
const scanRoots = [
  path.join(root, "crates/keldstone-http/src"),
  path.join(root, "crates/keldstone-http/tests"),
];

// Rows whose state is deliberately not "Covered".
const pinned = new Map([
  ["H1-RESP-008", "Partial"],
  ["H1-ENG-005", "Process"],
]);

async function walk(dir) {
  const out = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...(await walk(full)));
    } else if (entry.name.endsWith(".rs")) {
      out.push(full);
    }
  }
  return out;
}

const tests = new Set();
for (const file of (await Promise.all(scanRoots.map(walk))).flat()) {
  const source = await readFile(file, "utf8");
  for (const match of source.matchAll(/fn (h1_[a-z0-9_]+)\s*\(/g)) {
    tests.add(match[1]);
  }
}

const matrix = await readFile(matrixPath, "utf8");
const rowPattern =
  /^(\| H1-[A-Z]+-\d+ \|.*\| )(Planned|Policy|Covered|Partial|Process|Deferred)( \|)$/;
const counts = new Map();
const uncovered = [];
const lines = matrix.split("\n").map((line) => {
  const match = rowPattern.exec(line);
  if (!match) return line;

  const id = line.slice(2, line.indexOf(" |")).trim();
  const prefix = id.toLowerCase().replaceAll("-", "_") + "_";
  const hasTest = [...tests].some((test) => test.startsWith(prefix));

  let state;
  if (pinned.has(id)) {
    state = pinned.get(id);
  } else if (hasTest) {
    state = "Covered";
  } else {
    state = match[2] === "Covered" ? "Planned" : match[2];
    uncovered.push(id);
  }

  counts.set(state, (counts.get(state) ?? 0) + 1);
  return `${match[1]}${state}${match[3]}`;
});

await writeFile(matrixPath, lines.join("\n"));
console.log(
  [...counts.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([state, count]) => `${state}=${count}`)
    .join(" "),
);
if (uncovered.length > 0) {
  console.log(`uncovered: ${uncovered.join(", ")}`);
}

