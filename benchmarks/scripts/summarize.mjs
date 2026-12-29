// Summarize oha JSON results into a markdown table.
//
// Usage: node summarize.mjs <raw-dir>
// Expected layout: <raw-dir>/<label>/<label>__<workload>__t<N>.json
// Optional resource samples may be stored next to each result as
// <label>__<workload>__t<N>.resources.json.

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
  "keldstone",
  "framework",
  "fastify",
  "adapter",
  "bridge",
  "keldstone-node",
  "keldstone-fallback",
  "hyper-h2",
  "keldstone-h2",
  "framework-h2",
  "adapter-tls",
  "fastify-tls",
  "adapter-h2",
  "fastify-h2",
];

const PAIRED_COMPARISONS = [
  ["keldstone", "hyper"],
  ["framework", "hyper"],
  ["framework", "keldstone"],
  ["adapter", "fastify"],
  ["keldstone-h2", "hyper-h2"],
  ["framework-h2", "hyper-h2"],
  ["framework-h2", "keldstone-h2"],
  ["adapter-tls", "fastify-tls"],
  ["adapter-h2", "fastify-h2"],
];

function median(values) {
  const sorted = [...values].sort((a, b) => a - b);
  if (sorted.length === 0) return NaN;
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 0
    ? (sorted[middle - 1] + sorted[middle]) / 2
    : sorted[middle];
}

function cpuUsPerRequest(sample) {
  const resources = sample.resources;
  if (resources === null || resources === undefined) return undefined;
  const cpuTicks = Number(resources.cpu_ticks);
  const clockTicks = Number(resources.clock_ticks);
  const requests =
    Number(sample.data.summary.requestsPerSec) *
    Number(sample.data.summary.total);
  if (
    !Number.isFinite(cpuTicks) ||
    !Number.isFinite(clockTicks) ||
    !Number.isFinite(requests) ||
    cpuTicks <= 0 ||
    clockTicks <= 0 ||
    requests <= 0
  ) {
    return undefined;
  }
  return (cpuTicks / clockTicks) * 1_000_000 / requests;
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
      return (left === -1 ? labelOrder.length : left) -
        (right === -1 ? labelOrder.length : right);
    }
    return a.localeCompare(b);
  });

const samplesByLabel = new Map();
for (const label of labels) {
  const dir = path.join(rawDir, label);
  const files = (await readdir(dir)).filter(
    (name) =>
      name.startsWith(`${label}__`) &&
      name.endsWith(".json") &&
      !name.endsWith(".resources.json"),
  );

  const byWorkload = new Map();
  for (const file of files) {
    const match = file.match(/^.+__(.+)__t(\d+)\.json$/);
    if (!match) continue;
    const workload = match[1];
    const trial = Number(match[2]);
    const data = JSON.parse(await readFile(path.join(dir, file), "utf8"));
    let resources;
    try {
      resources = JSON.parse(
        await readFile(
          path.join(dir, file.replace(/\.json$/, ".resources.json")),
          "utf8",
        ),
      );
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
    }
    if (!byWorkload.has(workload)) byWorkload.set(workload, new Map());
    byWorkload.get(workload).set(trial, { data, resources });
  }
  samplesByLabel.set(label, byWorkload);
}

const rows = [];
for (const [label, byWorkload] of samplesByLabel) {
  for (const workload of WORKLOAD_ORDER) {
    const samples = byWorkload.get(workload);
    if (!samples || samples.size === 0) continue;
    const values = [...samples.values()];

    const rps = median(values.map((sample) => sample.data.summary.requestsPerSec));
    const p50 = median(values.map((sample) => sample.data.metrics.latency_ms.p50));
    const p99 = median(values.map((sample) => sample.data.metrics.latency_ms.p99));
    const success = median(values.map((sample) => sample.data.summary.successRate));
    const bytes = median(values.map((sample) => sample.data.summary.sizePerRequest));
    const cpu = values
      .map(cpuUsPerRequest)
      .filter((value) => value !== undefined);

    rows.push({
      label,
      workload,
      trials: values.length,
      rps,
      p50,
      p99,
      success,
      bytes,
      cpuUsPerRequest: cpu.length === 0 ? undefined : median(cpu),
    });
  }
}

const hasCpu = rows.some((row) => row.cpuUsPerRequest !== undefined);
const header = [
  "Server",
  "Workload",
  "Trials",
  "Requests/sec",
  "p50 ms",
  "p99 ms",
  "Success",
  "Bytes/resp",
];
if (hasCpu) header.push("CPU µs/req");

console.log(`| ${header.join(" | ")} |`);
console.log(
  `|${header
    .map((_, index) => (index >= 2 ? "---:" : "---"))
    .join("|")}|`,
);
for (const row of rows) {
  const cells = [
    row.label,
    row.workload,
    String(row.trials),
    row.rps.toFixed(0),
    row.p50.toFixed(3),
    row.p99.toFixed(3),
    `${(row.success * 100).toFixed(2)}%`,
    row.bytes.toFixed(0),
  ];
  if (hasCpu) {
    cells.push(
      row.cpuUsPerRequest === undefined
        ? "-"
        : row.cpuUsPerRequest.toFixed(2),
    );
  }
  console.log(`| ${cells.join(" | ")} |`);
}

const pairedRows = [];
for (const workload of WORKLOAD_ORDER) {
  for (const [left, right] of PAIRED_COMPARISONS) {
    const leftTrials = samplesByLabel.get(left)?.get(workload);
    const rightTrials = samplesByLabel.get(right)?.get(workload);
    if (!leftTrials || !rightTrials) continue;
    const commonTrials = [...leftTrials.keys()]
      .filter((trial) => rightTrials.has(trial))
      .sort((a, b) => a - b);
    if (commonTrials.length === 0) continue;
    const ratios = commonTrials.map(
      (trial) =>
        leftTrials.get(trial).data.summary.requestsPerSec /
        rightTrials.get(trial).data.summary.requestsPerSec,
    );
    pairedRows.push({
      workload,
      left,
      right,
      trials: commonTrials.length,
      median: median(ratios),
      mean: ratios.reduce((sum, value) => sum + value, 0) / ratios.length,
      min: Math.min(...ratios),
      max: Math.max(...ratios),
    });
  }
}

if (pairedRows.length > 0) {
  console.log("");
  console.log("## Paired trials");
  console.log("");
  console.log("Throughput ratios are left/right; > 1 means the left server is faster.");
  console.log("");
  console.log("| Workload | Left | Right | Trials | Median ratio | Mean | Min | Max |");
  console.log("|---|---|---|---:|---:|---:|---:|---:|");
  for (const row of pairedRows) {
    console.log(
      `| ${row.workload} | ${row.left} | ${row.right} | ${row.trials} | ${row.median.toFixed(3)} | ${row.mean.toFixed(3)} | ${row.min.toFixed(3)} | ${row.max.toFixed(3)} |`,
    );
  }
}

if (rows.length === 0) {
  console.error("no matching oha results found");
  process.exit(1);
}
