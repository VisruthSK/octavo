import { readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { buildCosts, costsPath, ENGINES, engineOf, mergeCosts, readCosts, reportFiles } from "./costs.mjs";
import { assign, assignAfter } from "./sharding.mjs";

const root = resolve(import.meta.dirname, "..");

export const imbalance = ({ handWritten, upstream, measured, costs, count, engine }) => {
  const upstreamShards = assign(upstream, costs, count, engine);
  const handWrittenShards = assignAfter(handWritten, upstream, costs, count, engine);
  const loads = upstreamShards.map((items, index) =>
    [...items, ...handWrittenShards[index]].reduce((sum, item) => sum + (measured[item.id]?.[engine] ?? 0), 0),
  );
  const mean = loads.reduce((sum, load) => sum + load, 0) / count;
  return mean === 0 ? 0 : Math.max(...loads) / mean - 1;
};

export const refreshCosts = ({ previous, measured, handWritten, upstream, counts, weight = 0.5, tolerance = 0.1 }) => {
  const unbalanced = ENGINES.filter((engine) => counts[engine] > 1 && imbalance({ handWritten, upstream, measured, costs: previous, count: counts[engine], engine }) > tolerance);
  const adopted = Object.fromEntries(
    Object.entries(measured).map(([id, engines]) => [id, Object.fromEntries(Object.entries(engines).filter(([engine]) => unbalanced.includes(engine)))]),
  );
  return { table: mergeCosts(previous, adopted, weight), unbalanced };
};

if (process.argv[1]?.endsWith("refresh-costs.mjs")) {
  const [reports, ...flags] = process.argv.slice(2);
  const flag = (name, fallback) => (flags.includes(name) ? flags[flags.indexOf(name) + 1] : fallback);
  const target = flag("--into", costsPath);
  const measured = buildCosts(reports);
  const files = reportFiles(reports);
  const counts = Object.fromEntries(ENGINES.map((engine) => [engine, files.filter((file) => engineOf(file) === engine).length]));
  const present = (rows, tier) => rows.filter((row) => row.tier === tier || measured[row.id]);
  const handWritten = present(JSON.parse(readFileSync(join(root, "corpus", "manifest.json"), "utf8")), "subset");
  const upstream = present(JSON.parse(readFileSync(join(root, "corpus", "selection.json"), "utf8")), "subset");
  const { table, unbalanced } = refreshCosts({
    previous: readCosts(flag("--from", target)),
    measured,
    handWritten,
    upstream,
    counts,
    weight: Number(flag("--weight", 0.5)),
    tolerance: Number(flag("--tolerance", 0.1)),
  });
  console.log(unbalanced.length ? `Rebalancing ${unbalanced.join(", ")}` : "Every engine is balanced within tolerance, keeping the table");
  if (unbalanced.length) writeFileSync(target, `${JSON.stringify(table, null, 2)}\n`);
}
