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
      const measured = captureSeconds(row);
      if (measured === 0) continue;
      seconds[row.id] ??= {};
      seconds[row.id][engine] = (seconds[row.id][engine] ?? 0) + measured;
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

export const COST_STEP = 10;

const coarse = (seconds) => Math.max(COST_STEP, Math.round(seconds / COST_STEP) * COST_STEP);

export function mergeCosts(previous, measured, weight = 1) {
  const merged = structuredClone(previous);
  for (const [id, engines] of Object.entries(measured)) {
    merged[id] = typeof merged[id] === "object" && merged[id] !== null ? merged[id] : {};
    for (const [engine, seconds] of Object.entries(engines)) {
      const before = merged[id][engine];
      merged[id][engine] = coarse(typeof before === "number" ? before * (1 - weight) + seconds * weight : seconds);
    }
  }
  return Object.fromEntries(Object.keys(merged).sort().map((id) => [id, merged[id]]));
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
  const [reports = root, ...flags] = process.argv.slice(2);
  const flag = (name, fallback) => (flags.includes(name) ? flags[flags.indexOf(name) + 1] : fallback);
  const target = flag("--into", costsPath);
  const weight = Number(flag("--weight", 1));
  const measured = buildCosts(reports);
  if (Object.keys(measured).length > 0) {
    writeFileSync(target, `${JSON.stringify(mergeCosts(readCosts(target), measured, weight), null, 2)}
`);
    console.log(`Merged ${Object.keys(measured).length} measured documents into ${target}`);
  } else {
    console.log("No measured documents found, nothing written");
  }
}
