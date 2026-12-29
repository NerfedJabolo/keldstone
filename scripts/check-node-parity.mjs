#!/usr/bin/env node
// Audit the Node adapter parity matrix so new Partial/No rows carry an
// explicit decision or point at the pending dedicated-host gates.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const roadmap = readFileSync(
  resolve(root, "docs", "node-parity-roadmap.md"),
  "utf8",
);
const start = roadmap.indexOf("## 5. Parity matrix");
const end = roadmap.indexOf("## 6.", start);
if (start === -1 || end === -1) {
  console.error("cannot locate the parity matrix in docs/node-parity-roadmap.md");
  process.exit(1);
}
const section = roadmap.slice(start, end);
const rows = [];
for (const line of section.split("\n")) {
  if (!line.startsWith("|") || line.includes("---")) {
    continue;
  }
  const cells = line
    .slice(1, line.endsWith("|") ? -1 : undefined)
    .split("|")
    .map((cell) => cell.trim());
  if (cells.length !== 4) {
    continue;
  }
  const [capability, current, target, path] = cells;
  if (capability === "Capability" || target === "Target") {
    continue;
  }
  rows.push({ capability, current, target, path });
}

const unexplained = [];
for (const row of rows) {
  const partialOrNo = /^(Partial|No)\b/.test(row.current);
  if (!partialOrNo) {
    continue;
  }
  const isNativeException = row.current.includes("ADR 0036");
  const isDedicatedHostGate = row.capability.startsWith("Dedicated-host");
  const isKeldstoneExcluded = row.target === "N/A";
  if (!isNativeException && !isDedicatedHostGate && !isKeldstoneExcluded) {
    unexplained.push(row);
  }
}

const counts = { Yes: 0, Partial: 0, No: 0, "N/a": 0, Other: 0 };
for (const row of rows) {
  if (row.target === "N/A") counts["N/a"] += 1;
  else if (row.current.startsWith("Yes")) counts.Yes += 1;
  else if (row.current.startsWith("Partial")) counts.Partial += 1;
  else if (row.current.startsWith("No")) counts.No += 1;
  else if (row.current.startsWith("N/A")) counts["N/a"] += 1;
  else counts.Other += 1;
}
for (const row of rows) {
  if (
    row.target !== "N/A" &&
    (row.current.startsWith("Partial") || row.current.startsWith("No"))
  ) {
    console.log(
      `[${row.current.startsWith("Partial") ? "Partial" : "No"}] ${row.capability}`,
    );
  }
}
if (unexplained.length > 0) {
  console.error(
    "unexplained Partial/No parity rows (add evidence, an ADR exception, or a dedicated-host gate note):",
  );
  for (const row of unexplained) {
    console.error(`- ${row.capability}: ${row.current}`);
  }
  process.exit(1);
}
console.log(
  `Node parity matrix: ${counts.Yes} Yes, ${counts.Partial} Partial, ${counts.No} No, ${counts["N/a"]} N/A, ${counts.Other} other. Remaining Partial/No rows are documented native-preview exceptions or pending dedicated-host gates.`,
);
