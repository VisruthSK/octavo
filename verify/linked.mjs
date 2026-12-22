import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { brotliCompressSync, constants } from "node:zlib";
import { readCosts } from "../corpus/costs.mjs";
import { shardSlice } from "../corpus/sharding.mjs";
import { renderLinked, renderedPath } from "../corpus/upstream.mjs";
import { engineName } from "./engines/index.mjs";
import { browserIdentity, closeBrowser, verify } from "./verify.mjs";

const root = resolve(import.meta.dirname, "..");
const flag = (name, fallback) => {
  const at = process.argv.indexOf(`--${name}`);
  return at < 0 ? fallback : (process.argv[at + 1] ?? fallback);
};
const tier = flag("tier", "subset");
const level = flag("level", "serve");
const filter = new RegExp(flag("filter", "."));
const browser = process.argv.includes("--browser");
const binary = resolve(flag("binary", join(root, "target", "release", process.platform === "win32" ? "octavo.exe" : "octavo")));
const outDirectory = resolve(flag("out", join(root, "out", "linked")));
const [position, count] = flag("shard", "").split("/").map(Number);
const shard = count ? { index: position - 1, count } : undefined;
const selectionPath = join(root, "corpus", "selection.json");
const allEntries = existsSync(selectionPath)
  ? JSON.parse(readFileSync(selectionPath, "utf8")).filter((entry) => tier === "full" || entry.tier === tier)
  : [];
const costs = readCosts();
const selected = shardSlice(allEntries, shard, costs, engineName({})).filter((entry) => filter.test(entry.id));

const wire = (path) =>
  brotliCompressSync(readFileSync(path), { params: { [constants.BROTLI_PARAM_QUALITY]: 5 } }).length;
const octavo = (input, output) => {
  const run = spawnSync(binary, [input, output, "--level", level, "--no-fetch"], { encoding: "utf8" });
  return run.status === 0 ? { size: statSync(output).size, wire: wire(output) } : { error: (run.stderr.trim().split("\n")[0] ?? "").slice(0, 2000) };
};

if (browser) await browserIdentity();
mkdirSync(outDirectory, { recursive: true });
const rows = [];
for (const entry of selected) {
  const row = { id: entry.id };
  try {
    const embeddedFile = renderedPath(entry.id);
    if (!existsSync(embeddedFile)) {
      rows.push({ ...row, note: `missing rendered embedded file: ${embeddedFile}` });
      continue;
    }
    const linked = await renderLinked(entry);
    if (!linked.page) {
      linked.discard?.();
      rows.push({ ...row, note: "the linked render failed" });
      continue;
    }
    const embeddedRoute = octavo(embeddedFile, join(outDirectory, `${entry.id}.from-embedded.html`));
    const stem = linked.stem ?? basename(linked.page, ".html");
    const linkedOutput = join(linked.directory, `${stem}.octavo.html`);
    const linkedRoute = octavo(linked.page, linkedOutput);
    Object.assign(row, { embeddedRoute, linkedRoute });
    if (linkedRoute.error) row.note = linkedRoute.error;
    else if (browser) {
      const report = await verify(linked.page, linkedOutput, { linked: true, roots: { original: linked.root, optimized: linked.root } });
      const issues = report.flatMap(({ scenario, issues: found }) => found.map((issue) => `${scenario}: ${issue}`));
      row.issues = issues;
    }
    rmSync(linkedOutput, { force: true });
    linked.discard?.();
    rows.push(row);
    const ratio = row.linkedRoute.size ? (row.linkedRoute.size / row.embeddedRoute.size).toFixed(3) : "-";
    console.log(entry.id.padEnd(64), row.note ? `REFUSED ${row.note}` : `linked/embedded size ${ratio}${row.issues ? (row.issues.length ? `  FAIL ${row.issues[0].slice(0, 1500)}` : "  browser ok") : ""}`);
  } catch (err) {
    rows.push({ ...row, note: `exception: ${err?.message || err}` });
    console.log(entry.id.padEnd(64), `ERROR ${err?.message || err}`);
  }
}
if (browser) await closeBrowser();

const worked = rows.filter((row) => row.linkedRoute && !row.note && row.embeddedRoute?.size);
const sum = (key, field) => worked.reduce((total, row) => total + row[key][field], 0);
const lines = [
  `| ${"Documents".padEnd(10)} | Optimized from the embedded render | Optimized from the linked render | Ratio |`,
  "|---|---|---|---|",
  `| ${worked.length} of ${rows.length} (${level}) | ${(sum("embeddedRoute", "size") / 1048576).toFixed(2)} MiB | ${(sum("linkedRoute", "size") / 1048576).toFixed(2)} MiB | ${(sum("linkedRoute", "size") / sum("embeddedRoute", "size")).toFixed(3)} |`,
  "",
  `Brotli: ${(sum("embeddedRoute", "wire") / 1048576).toFixed(2)} MiB against ${(sum("linkedRoute", "wire") / 1048576).toFixed(2)} MiB`,
  "",
  ...rows.filter((row) => row.note).map((row) => `- ${row.id}: ${row.note}`),
  ...rows.filter((row) => row.issues?.length).map((row) => `- ${row.id}: ${row.issues.slice(0, 2).join("; ")}`),
];
writeFileSync(join(outDirectory, "report.md"), `${lines.join("\n")}\n`);
console.log(`\n${lines.join("\n")}`);
process.exit(rows.some((row) => row.note || row.issues?.length) ? 1 : 0);
