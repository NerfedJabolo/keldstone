#!/usr/bin/env node

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

import { generateClient } from "./generate.js";

const USAGE = `Usage: keldstone-client-gen <manifest.json> [output.ts]

Reads a Keldstone contract manifest and writes a typed TypeScript fetch client.
When output.ts is omitted or "-", the client is written to stdout.`;

function main(): void {
  const args = process.argv.slice(2);
  if (
    args.length < 1 ||
    args.length > 2 ||
    args.includes("-h") ||
    args.includes("--help")
  ) {
    console.error(USAGE);
    process.exitCode = 2;
    return;
  }

  const manifestPath = args[0];
  const outputPath = args[1];
  if (manifestPath === undefined) {
    console.error(USAGE);
    process.exitCode = 2;
    return;
  }

  const source = readFileSync(manifestPath, "utf8");
  let manifest: unknown;
  try {
    manifest = JSON.parse(source);
  } catch (error) {
    throw new Error(
      `cannot parse manifest ${JSON.stringify(manifestPath)}: ${error instanceof Error ? error.message : String(error)}`,
    );
  }

  const client = generateClient(manifest);
  if (outputPath === undefined || outputPath === "-") {
    process.stdout.write(client);
    return;
  }

  mkdirSync(dirname(outputPath), { recursive: true });
  writeFileSync(outputPath, client);
  console.error(`wrote ${outputPath}`);
}

try {
  main();
} catch (error) {
  console.error(
    `keldstone-client-gen: ${error instanceof Error ? error.message : String(error)}`,
  );
  process.exitCode = 1;
}

