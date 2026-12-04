import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
export const costsPath = join(import.meta.dirname, "costs.json");
export const DEFAULT_FALLBACK_COST = 38;
export const ENGINES = ["chromium", "firefox", "webkit"];

const reportFiles = (target) => {
  if (!existsSync(target)) return [];
  if (!statSync(target).isDirectory()) return target.endsWith("report.json") ? [target] : [];
  return readdirSync(target).flatMap((entry) => reportFiles(join(target, entry)));
};

const engineOf = (file) => ENGINES.find((engine) => file.includes(`engines-${engine}-`));

const captureSeconds = (row) => {
  let milliseconds = 0;
  for (const scenario of row.scenarios ?? []) {
    for (const phase of Object.values(scenario.metrics?.phases ?? {})) milliseconds += phase;
  }
  return milliseconds / 1000;
};

export function buildCosts(source = root) {
  const seconds = {};
  for (const file of reportFiles(source)) {
    const engine = engineOf(file);
    if (!engine) continue;
    for (const row of Object.values(JSON.parse(readFileSync(file, "utf8")))) {
      seconds[row.id] ??= {};
      seconds[row.id][engine] = (seconds[row.id][engine] ?? 0) + captureSeconds(row);
    }
  }
  const table = {};
  for (const id of Object.keys(seconds).sort()) {
    table[id] = {};
    for (const engine of ENGINES) {
      if (seconds[id][engine] !== undefined) table[id][engine] = Math.max(1, Math.round(seconds[id][engine]));
    }
  }
  return table;
}

export function readCosts(path = costsPath) {
  if (!existsSync(path)) return {};
  return JSON.parse(readFileSync(path, "utf8"));
}

export function costOf(doc, costs = {}, engine = "chromium") {
  const id = typeof doc === "string" ? doc : doc?.id;
  const entry = id ? costs[id] : undefined;
  if (typeof entry === "number") return entry;
  if (entry && typeof entry === "object") {
    if (typeof entry[engine] === "number") return entry[engine];
    const first = Object.values(entry).find((v) => typeof v === "number");
    if (first !== undefined) return first;
  }
  if (doc?.bytes) return Math.max(1, Math.round(doc.bytes / 1024));
  return DEFAULT_FALLBACK_COST;
}

if (process.argv[1]?.endsWith("costs.mjs")) {
  const table = buildCosts(process.argv[2] ?? root);
  if (Object.keys(table).length > 0) {
    writeFileSync(costsPath, `${JSON.stringify(table, null, 2)}\n`);
    console.log(`Wrote ${Object.keys(table).length} costs to ${costsPath}`);
  }
}
