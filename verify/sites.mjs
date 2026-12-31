import { execFile } from "node:child_process";
import { cpSync, existsSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { basename, join, relative, resolve } from "node:path";
import { parseArgs, promisify } from "node:util";
import { cacheDirectory } from "../corpus/build.mjs";
import { fetchSource } from "../corpus/upstream.mjs";
import { compareSearch } from "./search.mjs";
import { compareSite } from "./site.mjs";
import { browserIdentity, closeBrowser } from "./verify.mjs";

const root = resolve(import.meta.dirname, "..");
const binary = resolve(process.env.OCTAVO ?? join(root, "target", "release", process.platform === "win32" ? "octavo.exe" : "octavo"));
const quarto = process.env.QUARTO ?? "quarto";
const execute = promisify(execFile);

const readJson = (path) => JSON.parse(readFileSync(path, "utf8"));
const catalogue = readJson(join(root, "corpus", "sites.json"));
const sources = new Map([...readJson(join(root, "corpus", "sources.json")), ...catalogue.sources].map((source) => [source.name, source]));

async function render({ name, source, path, omit = [] }) {
  const project = join(cacheDirectory, "sites", name);
  const from = join(source ? await fetchSource(sources.get(source)) : root, path);
  rmSync(project, { recursive: true, force: true });
  cpSync(from, project, { recursive: true, filter: (file) => !/^(_site.*|_book|\.quarto)$/.test(basename(file)) && !omit.includes(relative(from, file)) });
  await execute(quarto, ["render", project, "--to", "html"], { maxBuffer: 1 << 26 });
  return join(project, ["_site", "_book"].find((output) => existsSync(join(project, output))));
}

const reencodedImages = (directory) =>
  readdirSync(directory, { recursive: true }).filter((file) => /\.(avif|webp)$/.test(file));

async function check({ name, searches }, original, level) {
  const optimize = async (suffix, ...args) => {
    const output = `${original}.${suffix}`;
    await execute(binary, [original, output, ...args], { maxBuffer: 1 << 26 });
    return output;
  };
  const optimized = await optimize("min", "--level", "serve");
  const problems = [...await compareSite(original, optimized, { level }), ...await compareSearch(original, optimized, searches)];
  const exact = await optimize("exact", "--level", "exact");
  const exactProblems = [...await compareSite(original, exact, { level: "exact" }), ...await compareSearch(original, exact, searches)];
  problems.push(...exactProblems.map((problem) => `--level exact: ${problem}`));
  const lossy = await optimize("lossy", "--level", "serve", "--lossy-images");
  const reencoded = reencodedImages(lossy).length - reencodedImages(original).length;
  if (reencoded) {
    console.log(`${name}: ${reencoded} images re-encoded`);
    problems.push(...(await compareSite(original, lossy, { lossy: true, level })).map((problem) => `--lossy-images: ${problem}`));
  }
  return { reencoded, problems: problems.map((problem) => `${name}: ${problem}`) };
}

const { values: { level }, positionals: wanted } = parseArgs({ options: { level: { type: "string", default: "serve" } }, allowPositionals: true });
const names = catalogue.sites.map(({ name }) => name);
const unknown = wanted.filter((name) => !names.includes(name));
if (unknown.length) throw new Error(`unknown site ${unknown.join(", ")}, expected ${names.join(", ")}`);
const selected = catalogue.sites.filter(({ name }) => !wanted.length || wanted.includes(name));
await browserIdentity();
const originals = await Promise.all(selected.map(render));
const problems = [];
let reencoded = 0;
const results = await Promise.all(selected.map((site, index) => check(site, originals[index], level)));
for (const result of results) {
  problems.push(...result.problems);
  reencoded += result.reencoded;
}
await closeBrowser();
if (!wanted.length && !reencoded) problems.push("--lossy-images re-encoded no image on any site");
for (const problem of problems) console.log(problem.slice(0, 400));
console.log(problems.length ? `${problems.length} problems` : "every site matches");
process.exit(problems.length ? 1 : 0);
