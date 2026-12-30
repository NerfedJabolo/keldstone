import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

export const packageRoot = fileURLToPath(new URL("..", import.meta.url));
const tscBin = join(packageRoot, "node_modules", ".bin", "tsc");

export function readConsumer() {
  return readFileSync(join(packageRoot, "tests", "consumer.ts"), "utf8");
}

export function compileGenerated(clientCode, consumerCode = readConsumer()) {
  const directory = mkdtempSync(join(packageRoot, ".test-tmp-"));
  writeFileSync(join(directory, "client.ts"), clientCode);
  writeFileSync(join(directory, "consumer.ts"), consumerCode);
  writeFileSync(
    join(directory, "tsconfig.json"),
    JSON.stringify(
      {
        compilerOptions: {
          target: "ES2022",
          module: "NodeNext",
          moduleResolution: "NodeNext",
          lib: ["ES2022", "DOM", "DOM.Iterable"],
          types: ["node"],
          strict: true,
          skipLibCheck: true,
          outDir: "out",
          rootDir: ".",
        },
        include: ["*.ts"],
      },
      null,
      2,
    ),
  );

  const compiler = existsSync(tscBin) ? tscBin : "tsc";
  const result = spawnSync(compiler, ["-p", "tsconfig.json"], {
    cwd: directory,
    encoding: "utf8",
  });
  if (result.status !== 0) {
    rmSync(directory, { recursive: true, force: true });
    throw new Error(
      `generated TypeScript did not compile:\n${result.stdout}\n${result.stderr}`,
    );
  }
  return { directory, clientJs: join(directory, "out", "client.js") };
}
