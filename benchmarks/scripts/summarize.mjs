// Summarize oha JSON results into a markdown table.
//
// Usage: node summarize.mjs <raw-dir>
// Expected layout: <raw-dir>/<label>/<label>__<workload>__t<N>.json

import { readdir, readFile } from "node:fs/promises";
import path from "node:path";

const WORKLOAD_ORDER = [
  "static",
  "static-close",
  "param",
  "json",
  "echo-1k",
  "echo-64k",
];

const labelOrder = [
  "hyper",
  "fastify",
  "rustify",
  "rustify-node",
  "rustify-fallback",
];

function median(values) {
  const sorted = [...values].sort((a, b) => a - b);
  if (sorted.length === 0) return NaN;
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 0
    ? (sorted[middle - 1] + sorted[middle]) / 2
    : sorted[middle];
}

const rawDir = process.argv[2];
if (!rawDir) {
  console.error("usage: node summarize.mjs <raw-dir>");
  process.exit(2);
}

const labels = (await readdir(rawDir, { withFileTypes: true }))
  .filter((entry) => entry.isDirectory())
  .map((entry) => entry.name)
  .sort((a, b) => {
    const left = labelOrder.indexOf(a);
    const right = labelOrder.indexOf(b);
    if (left !== -1 || right !== -1) {
      return (left === -1 ? labelOrder.length : left) - (right === -1 ? labelOrder.length : right);
    }
    return a.localeCompare(b);
  });

const rows = [];
const runLabels = new Set();

for (const label of labels) {
  const dir = path.join(rawDir, label);
  const files = (await readdir(dir)).filter(
    (name) => name.startsWith(`${label}__`) && name.endsWith(".json"),
  );

  const byWorkload = new Map();
  for (const file of files) {
    const match = file.match(/^.+__(.+)__t\d+\.json$/);
    if (!match) continue;
    const workload = match[1];
    const data = JSON.parse(await readFile(path.join(dir, file), "utf8"));
    if (!byWorkload.has(workload)) byWorkload.set(workload, []);
    byWorkload.get(workload).push(data);
  }

  for (const workload of WORKLOAD_ORDER) {
    const samples = byWorkload.get(workload);
    if (!samples || samples.length === 0) continue;

    const rps = median(samples.map((sample) => sample.summary.requestsPerSec));
    const p50 = median(samples.map((sample) => sample.metrics.latency_ms.p50));
    const p99 = median(samples.map((sample) => sample.metrics.latency_ms.p99));
    const success = median(samples.map((sample) => sample.summary.successRate));
    const bytes = median(samples.map((sample) => sample.summary.sizePerRequest));

    rows.push({
      label,
      workload,
      trials: samples.length,
      rps,
      p50,
      p99,
      success,
      bytes,
    });
    runLabels.add(label);
  }
}

console.log("| Server | Workload | Trials | Requests/sec | p50 ms | p99 ms | Success | Bytes/resp |");
console.log("|---|---|---:|---:|---:|---:|---:|---:|");
for (const row of rows) {
  console.log(
    `| ${row.label} | ${row.workload} | ${row.trials} | ${row.rps.toFixed(0)} | ${row.p50.toFixed(3)} | ${row.p99.toFixed(3)} | ${(row.success * 100).toFixed(2)}% | ${row.bytes.toFixed(0)} |`,
  );
}

if (rows.length === 0) {
  console.error("no matching oha results found");
  process.exit(1);
}

