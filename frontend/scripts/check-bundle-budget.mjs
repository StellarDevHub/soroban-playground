import { promises as fs } from "node:fs";
import path from "node:path";

const root = process.cwd();
const chunksRoot = path.join(root, ".next", "static", "chunks");
const budget = Number(process.env.BUNDLE_BUDGET_BYTES ?? 8_000_000);

async function files(dir) {
  const entries = await fs.readdir(dir, { withFileTypes: true }).catch(() => []);
  const result = [];
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) result.push(...(await files(full)));
    else if (entry.name.endsWith(".js")) result.push(full);
  }
  return result;
}

const report = { generatedAt: new Date().toISOString(), budgetBytes: budget, chunks: [], totalBytes: 0 };
for (const file of await files(chunksRoot)) {
  const bytes = (await fs.stat(file)).size;
  report.chunks.push({ file: path.relative(root, file).replaceAll("\\", "/"), bytes });
  report.totalBytes += bytes;
}
report.chunks.sort((a, b) => b.bytes - a.bytes);
await fs.writeFile(path.join(root, "bundle-report.json"), JSON.stringify(report, null, 2) + "\n");
console.log(`Bundle JavaScript: ${report.totalBytes} bytes (budget ${budget})`);
if (report.totalBytes > budget) process.exitCode = 1;
