import { execFile } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { cpus } from "node:os";
import { join, resolve } from "node:path";
import { brotliCompressSync, constants } from "node:zlib";
import { readCosts } from "../corpus/costs.mjs";
import { shardSlice } from "../corpus/sharding.mjs";
import { pool, renderedPath, withLinkedRender } from "../corpus/upstream.mjs";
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
const jobs = Number(flag("jobs", cpus().length));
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
const octavo = (input, output) =>
  new Promise((done) => {
    execFile(binary, [input, output, "--level", level, "--no-fetch"], { encoding: "utf8" }, (error, _, stderr) =>
      done(error ? { error: ((stderr || error.message).trim().split("\n")[0] ?? "").slice(0, 2000) } : { size: statSync(output).size, wire: wire(output) }),
    );
  });

const check = (entry, embeddedFile) =>
  withLinkedRender(entry, async ({ page, output, root: served, reason }) => {
    if (reason) return { note: `the linked render failed: ${reason}` };
    const [embeddedRoute, linkedRoute] = await Promise.all([
      octavo(embeddedFile, join(outDirectory, `${entry.id}.from-embedded.html`)),
      octavo(page, output),
    ]);
    if (linkedRoute.error) return { embeddedRoute, linkedRoute, note: linkedRoute.error };
    if (!browser) return { embeddedRoute, linkedRoute };
    const report = await verify(page, output, { linked: true, roots: { original: served, optimized: served } });
    return { embeddedRoute, linkedRoute, issues: report.flatMap(({ scenario, issues }) => issues.map((issue) => `${scenario}: ${issue}`)) };
  });

const outcome = ({ note, issues, embeddedRoute, linkedRoute }) => {
  if (note) return `REFUSED ${note}`;
  const verdict = !issues ? "" : issues.length ? `  FAIL ${issues[0].slice(0, 1500)}` : "  browser ok";
  return `linked/embedded size ${(linkedRoute.size / embeddedRoute.size).toFixed(3)}${verdict}`;
};

if (browser) await browserIdentity();
mkdirSync(outDirectory, { recursive: true });
const rows = selected.map(({ id }) => ({ id }));
await pool([...selected.entries()], jobs, async ([at, entry]) => {
  const embeddedFile = renderedPath(entry.id);
  const result = existsSync(embeddedFile)
    ? await check(entry, embeddedFile).catch((error) => ({ note: `exception: ${error?.message || error}` }))
    : { note: `missing rendered embedded file: ${embeddedFile}` };
  Object.assign(rows[at], result);
  console.log(entry.id.padEnd(64), outcome(result));
});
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
