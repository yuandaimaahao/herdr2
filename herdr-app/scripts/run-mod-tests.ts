import { readdirSync } from "node:fs";
import { resolve } from "node:path";

process.chdir(resolve(import.meta.dir, ".."));
const files = readdirSync("scripts")
  .filter((f) => f.endsWith(".test.ts") && f !== "docs.test.ts")
  .sort()
  .map((f) => `scripts/${f}`);

if (files.length === 0) {
  console.error("No mod test files found under scripts/*.test.ts");
  process.exit(1);
}

const proc = Bun.spawnSync(["bun", "test", ...files], {
  stdio: ["inherit", "inherit", "inherit"],
});
process.exit(proc.exitCode);
