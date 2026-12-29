#!/usr/bin/env node

import {
  existsSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { spawnSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";

const USAGE = `Usage: keldstone-node <command> [options]

Commands:
  new <name> [--template api|web|full]   Create a starter project
  routes [manifest-or-openapi.json]      Print a route table
  openapi [openapi.json] [--out file]    Validate and pretty-print OpenAPI 3.1
  client [manifest.json] [output.ts]     Run keldstone-client-gen
  dev                                    Run the package dev script`;

interface CliErrorOptions {
  code?: number;
}

function fail(message: string, options: CliErrorOptions = {}): void {
  process.stderr.write(`keldstone-node: ${message}\n`);
  process.exitCode = options.code ?? 1;
}

function main(): void {
  const args = process.argv.slice(2);
  if (args.length === 0 || args[0] === "--help" || args[0] === "-h") {
    process.stdout.write(`${USAGE}\n`);
    return;
  }
  const command = args[0];
  const rest = args.slice(1);
  if (command === "new") {
    commandNew(rest);
  } else if (command === "routes") {
    commandRoutes(rest);
  } else if (command === "openapi") {
    commandOpenapi(rest);
  } else if (command === "client") {
    commandClient(rest);
  } else if (command === "dev") {
    commandDev(rest);
  } else {
    fail(`unknown command ${JSON.stringify(command)}`, { code: 2 });
  }
}

function commandNew(args: string[]): void {
  let name: string | undefined;
  let template = "api";
  for (let index = 0; index < args.length; index += 1) {
    const argument = args[index];
    if (argument === "--template") {
      index += 1;
      const value = args[index];
      if (value === undefined) {
        fail("`new --template` requires a value", { code: 2 });
        return;
      }
      template = value;
    } else if (argument.startsWith("--")) {
      fail(`unknown option ${argument}`, { code: 2 });
      return;
    } else if (name === undefined) {
      name = argument;
    } else {
      fail("`keldstone-node new` accepts one project name", { code: 2 });
      return;
    }
  }
  if (name === undefined) {
    fail("usage: keldstone-node new <name> [--template api|web|full]", {
      code: 2,
    });
    return;
  }
  if (template !== "api" && template !== "web" && template !== "full") {
    fail("template must be api, web, or full", { code: 2 });
    return;
  }
  if (
    name.includes("/") ||
    name.includes("\\") ||
    name === "." ||
    name === ".."
  ) {
    fail("project name must be a simple directory name", { code: 2 });
    return;
  }
  const target = resolve(process.cwd(), name);
  if (existsSync(target)) {
    fail(`target directory already exists: ${target}`);
    return;
  }
  const files = templateFiles(name, template);
  mkdirSync(target, { recursive: true });
  for (const [relative, content] of Object.entries(files)) {
    const file = join(target, relative);
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, content);
  }
  process.stdout.write(
    `created ${template} project ${JSON.stringify(name)} at ${target}\n`,
  );
}

function templateFiles(name: string, template: string): Record<string, string> {
  const packageJson = JSON.stringify(
    {
      name,
      version: "0.1.0",
      private: true,
      type: "module",
      scripts: {
        build: "tsc -p tsconfig.json",
        dev: "tsc -p tsconfig.json && node --watch dist/server.js",
        start: "node dist/server.js",
        export: "tsc -p tsconfig.json && node dist/export.js",
      },
      dependencies: { "keldstone-node": "^0.2.0" },
      devDependencies: {
        "@types/node": "^24.0.0",
        typescript: "^7.1.2",
      },
    },
    null,
    2,
  );
  const files: Record<string, string> = {
    "package.json": `${packageJson}\n`,
    "tsconfig.json": `${JSON.stringify(
      {
        compilerOptions: {
          target: "ES2022",
          module: "NodeNext",
          moduleResolution: "NodeNext",
          lib: ["ES2022"],
          types: ["node"],
          strict: true,
          skipLibCheck: true,
          rootDir: "src",
          outDir: "dist",
        },
        include: ["src/**/*.ts"],
      },
      null,
      2,
    )}\n`,
    ".gitignore": "node_modules/\ndist/\n.env\n",
    ".dockerignore": ".git\nnode_modules\ndist\n.env\n",
    "Dockerfile": [
      "FROM node:22-alpine AS build",
      "WORKDIR /app",
      "COPY package.json tsconfig.json ./",
      "RUN npm install",
      "COPY src ./src",
      "RUN npm run build",
      "FROM node:22-alpine",
      "WORKDIR /app",
      "ENV NODE_ENV=production",
      "COPY package.json ./",
      "RUN npm install --omit=dev",
      "COPY --from=build /app/dist ./dist",
      "EXPOSE 3000",
      "CMD [\"node\", \"dist/server.js\"]",
      "",
    ].join("\n"),
    "README.md": [
      `# ${name}`,
      "",
      "Generated Keldstone Node starter.",
      "",
      "```sh",
      "npm install",
      "npm run build",
      "npm start",
      "npm run export -- --manifest",
      "```",
      "",
      "Set `KELDSTONE_ADDR` to bind a different address; the default is",
      "`127.0.0.1:3000`.",
      "",
    ].join("\n"),
    "src/export.ts": [
      'import { buildServer } from "./app.js";',
      "",
      "const server = buildServer();",
      "if (process.argv.includes(\"--manifest-v3\")) {",
      "  process.stdout.write(server.contractManifestV3Json());",
      "} else if (process.argv.includes(\"--openapi\")) {",
      "  process.stdout.write(server.openapiJson());",
      "} else {",
      "  process.stdout.write(server.contractManifestJson());",
      "}",
      "",
    ].join("\n"),
    "src/server.ts": [
      'import { buildServer } from "./app.js";',
      "",
      `const address = process.env.KELDSTONE_ADDR ?? "127.0.0.1:3000";`,
      "const separator = address.lastIndexOf(\":\");",
      "if (separator <= 0) {",
      "  throw new Error(\"KELDSTONE_ADDR must be host:port\");",
      "}",
      "const host = address.slice(0, separator);",
      "const port = Number(address.slice(separator + 1));",
      "const server = buildServer();",
      "const info = await server.listen({ host, port });",
      "process.stdout.write(`listening on ${info.address}\\n`);",
      "const shutdown = () => {",
      "  void server.close().finally(() => process.exit(0));",
      "};",
      "process.once(\"SIGTERM\", shutdown);",
      "process.once(\"SIGINT\", shutdown);",
      "",
    ].join("\n"),
    "src/app.ts": [
      'import { createServer, json } from "keldstone-node";',
      "",
      "export function buildServer() {",
      "  const server = createServer({ requestId: true });",
      "  server.get(\"/health\", () => json({ status: \"ok\" }));",
      "  server.get(\"/users/{id}\", {",
      "    contract: {",
      "      operationId: \"getUser\",",
      "      input: {",
      "        path: [{ name: \"id\", schema: { kind: \"string\" } }],",
      "      },",
      "      response: { status: 200 },",
      "    },",
      "    handler: (ctx) => json({ id: ctx.params.id }),",
      "  });",
      "  return server;",
      "}",
      "",
    ].join("\n"),
  };

  if (template === "web" || template === "full") {
    files["public/index.html"] = [
      "<!doctype html>",
      "<html lang=\"en\">",
      "<head><meta charset=\"utf-8\"><title>" + name + "</title></head>",
      "<body><h1>" + name + "</h1><p>Generated Keldstone Node starter.</p></body>",
      "</html>",
      "",
    ].join("\n");
    const app = files["src/app.ts"];
    files["src/app.ts"] = app
      .replace(
        "const server = createServer({ requestId: true });",
        [
          "const server = createServer({ requestId: true });",
          "  server.serveStatic(\"/\", {",
          "    root: \"public\",",
          "    index: [\"index.html\"],",
          "  });",
        ].join("\n"),
      );
  }

  if (template === "full") {
    const app = files["src/app.ts"];
    files["src/app.ts"] = app
      .replace(
        'import { createServer, json } from "keldstone-node";',
        'import { randomBytes } from "node:crypto";\n\nimport { createServer, json, text } from "keldstone-node";',
      )
      .replace(
        "const server = createServer({ requestId: true });",
        [
          "const server = createServer({",
          "    requestId: true,",
          "    sessions: {",
          "      key: randomBytes(64),",
          "      secure: process.env.NODE_ENV === \"production\",",
          "    },",
          "  });",
          "  server.get(\"/page\", (ctx) => {",
          "    const visits = Number(ctx.session?.get(\"visits\") ?? 0) + 1;",
          "    ctx.session?.set(\"visits\", visits);",
          "    return text(`<!doctype html><h1>Visits: ${visits}</h1>`, {",
          "      headers: { \"content-type\": \"text/html; charset=utf-8\" },",
          "    });",
          "  });",
        ].join("\n"),
      );
    files["src/session_store.ts"] = [
      '// Replace this placeholder with SqlSessionStore or RedisSessionStore.',
      '// Both implement the same SessionStore interface used by `sessions.store`.',
      'import { SqlSessionStore, CREATE_SESSIONS_TABLE_SQL } from "keldstone-node";',
      "",
      "// Example wiring for an application-owned SQL driver:",
      "// const store = new SqlSessionStore({ client: sqlClient, dialect: \"postgres\" });",
      "// await sqlClient.query(CREATE_SESSIONS_TABLE_SQL, []);",
      "",
    ].join("\n");
  }
  return files;
}

function commandRoutes(args: string[]): void {
  const input = args.find((argument) => !argument.startsWith("--"));
  const path = resolve(process.cwd(), input ?? "contract-manifest.json");
  const document = readJson(path);
  const rows: Array<{ method: string; path: string; operation: string; summary: string }> = [];
  if (isRecord(document) && isRecord(document.paths)) {
    for (const [routePath, item] of Object.entries(document.paths)) {
      if (!isRecord(item)) continue;
      for (const method of ["get", "post", "put", "patch", "delete", "head", "options", "trace"]) {
        const operation = item[method];
        if (!isRecord(operation)) continue;
        rows.push({
          method: method.toUpperCase(),
          path: routePath,
          operation: typeof operation.operationId === "string" ? operation.operationId : "-",
          summary: typeof operation.summary === "string" ? operation.summary : "-",
        });
      }
    }
  } else if (isRecord(document) && Array.isArray(document.routes)) {
    for (const route of document.routes) {
      if (!isRecord(route)) continue;
      rows.push({
        method: typeof route.method === "string" ? route.method : "-",
        path: typeof route.path === "string" ? route.path : "-",
        operation: typeof route.operationId === "string" ? route.operationId : "-",
        summary: "-",
      });
    }
  } else {
    fail("input is not a contract manifest or OpenAPI document");
    return;
  }
  const widths = [
    Math.max(6, ...rows.map((row) => row.method.length)),
    Math.max(4, ...rows.map((row) => row.path.length)),
    Math.max(9, ...rows.map((row) => row.operation.length)),
  ];
  process.stdout.write(
    `${"METHOD".padEnd(widths[0])}  ${"PATH".padEnd(widths[1])}  ${"OPERATION".padEnd(widths[2])}  SUMMARY\n`,
  );
  for (const row of rows) {
    process.stdout.write(
      `${row.method.padEnd(widths[0])}  ${row.path.padEnd(widths[1])}  ${row.operation.padEnd(widths[2])}  ${row.summary}\n`,
    );
  }
}

function commandOpenapi(args: string[]): void {
  let input: string | undefined;
  let out: string | undefined;
  for (let index = 0; index < args.length; index += 1) {
    const argument = args[index];
    if (argument === "--out") {
      index += 1;
      out = args[index];
      if (out === undefined) {
        fail("`openapi --out` requires a value", { code: 2 });
        return;
      }
    } else if (argument.startsWith("--")) {
      fail(`unknown option ${argument}`, { code: 2 });
      return;
    } else if (input === undefined) {
      input = argument;
    } else {
      fail("`keldstone-node openapi` accepts one input file", { code: 2 });
      return;
    }
  }
  const path = resolve(process.cwd(), input ?? "openapi.json");
  const document = readJson(path);
  if (
    !isRecord(document) ||
    typeof document.openapi !== "string" ||
    !document.openapi.startsWith("3.1") ||
    !isRecord(document.paths)
  ) {
    fail("input must be an OpenAPI 3.1 document with paths");
    return;
  }
  const pretty = `${JSON.stringify(document, null, 2)}\n`;
  if (out === undefined || out === "-") {
    process.stdout.write(pretty);
    return;
  }
  const outputPath = resolve(process.cwd(), out);
  mkdirSync(dirname(outputPath), { recursive: true });
  writeFileSync(outputPath, pretty);
  process.stderr.write(`wrote ${outputPath}\n`);
}

function commandClient(args: string[]): void {
  const positional = args.filter((argument) => !argument.startsWith("--"));
  const manifest = positional[0] ?? "contract-manifest.json";
  const output = positional[1];
  const candidates: string[] = [];
  if (process.env.KELDSTONE_CLIENT_GEN !== undefined) {
    candidates.push(process.env.KELDSTONE_CLIENT_GEN);
  }
  candidates.push(resolve(process.cwd(), "node_modules", ".bin", "keldstone-client-gen"));
  let result: ReturnType<typeof spawnSync>;
  let lastError: unknown;
  for (const [index, candidate] of candidates.entries()) {
    if (index > 0 && !existsSync(candidate)) {
      continue;
    }
    result = spawnSync(
      candidate,
      output === undefined ? [manifest] : [manifest, output],
      { stdio: "inherit" },
    );
    if (result.error === undefined) {
      if (result.status !== 0) {
        process.exitCode = result.status ?? 1;
      }
      return;
    }
    lastError = result.error;
  }
  result = spawnSync(
    "keldstone-client-gen",
    output === undefined ? [manifest] : [manifest, output],
    { stdio: "inherit" },
  );
  if (result.error !== undefined) {
    fail(
      `failed to run keldstone-client-gen: ${String(lastError ?? result.error)}`,
    );
  } else if (result.status !== 0) {
    process.exitCode = result.status ?? 1;
  }
}

function commandDev(args: string[]): void {
  const result = spawnSync("npm", ["run", "dev", "--", ...args], {
    stdio: "inherit",
  });
  if (result.error !== undefined) {
    fail(`failed to run npm: ${String(result.error)}`);
  } else if (result.status !== 0) {
    process.exitCode = result.status ?? 1;
  }
}

function readJson(path: string): unknown {
  const source = readFileSync(path, "utf8");
  try {
    return JSON.parse(source) as unknown;
  } catch (error) {
    throw new Error(
      `cannot parse ${JSON.stringify(path)}: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

try {
  main();
} catch (error) {
  fail(error instanceof Error ? error.message : String(error));
}
