import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { reportFiles } from "./costs.mjs";

export const sizesPath = join(import.meta.dirname, "sizes.json");
export const GROWTH_LIMIT = 0.005;
export const UPDATE_COMMAND = "node corpus/sizes.mjs <directory of report.json files>";

const percent = (fraction) => `${fraction > 0 ? "+" : ""}${(fraction * 100).toFixed(2)}%`;
const sizeOf = (sizes, { id, level }) => sizes[id]?.[level];
const isMeasured = (row) => row.outBytes !== null && !row.excluded;

export const readSizes = (path = sizesPath) => (existsSync(path) ? JSON.parse(readFileSync(path, "utf8")) : {});

export function sizeProblem(row, sizes) {
  if (!isMeasured(row)) return null;
  const baseline = sizeOf(sizes, row);
  if (baseline === undefined) return `no size baseline: record one with ${UPDATE_COMMAND}`;
  const growth = row.outBytes / baseline - 1;
  return growth > GROWTH_LIMIT ? `output grew ${percent(growth)} over its baseline, from ${baseline} to ${row.outBytes} bytes` : null;
}

export function sizeChanges(rows, sizes) {
  const compared = rows.filter((row) => isMeasured(row) && sizeOf(sizes, row) !== undefined);
  const groups = Map.groupBy(compared, (row) => `${row.category} / ${row.level}`);
  return [...groups].sort(([a], [b]) => a.localeCompare(b)).map(([name, entries]) => {
    const baseline = entries.reduce((total, row) => total + sizeOf(sizes, row), 0);
    const current = entries.reduce((total, row) => total + row.outBytes, 0);
    return { name, documents: entries.length, baseline, current, change: percent(current / baseline - 1) };
  });
}

export function mergeSizes(previous, rows) {
  const merged = structuredClone(previous);
  for (const row of rows.filter(isMeasured)) {
    merged[row.id] = { ...merged[row.id], [row.level]: row.outBytes };
  }
  return merged;
}

export function formatSizes(sizes) {
  const lines = Object.keys(sizes).sort().map((id) => `  ${JSON.stringify(id)}: ${JSON.stringify(sizes[id])}`);
  return `{\n${lines.join(",\n")}\n}\n`;
}

const knownIds = () =>
  new Set(["manifest.json", "selection.json"].flatMap((name) => JSON.parse(readFileSync(join(import.meta.dirname, name), "utf8")).map(({ id }) => id)));

if (process.argv[1]?.endsWith("sizes.mjs")) {
  const files = process.argv.slice(2).flatMap(reportFiles);
  if (!files.length) {
    console.error(`usage: ${UPDATE_COMMAND}`);
    process.exit(2);
  }
  const rows = files.flatMap((file) => JSON.parse(readFileSync(file, "utf8")));
  const known = knownIds();
  const previous = Object.fromEntries(Object.entries(readSizes()).filter(([id]) => known.has(id)));
  for (const { name, documents, baseline, current, change } of sizeChanges(rows, previous)) {
    console.log(`${name}: ${baseline} to ${current} bytes over ${documents} documents (${change})`);
  }
  const sizes = mergeSizes(previous, rows);
  writeFileSync(sizesPath, formatSizes(sizes));
  console.log(`${Object.keys(sizes).length} of ${known.size} documents have a baseline`);
}
