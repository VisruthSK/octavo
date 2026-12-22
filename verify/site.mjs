import { existsSync, readFileSync, readdirSync } from "node:fs";
import { basename, join, relative, resolve, sep } from "node:path";
import { closeBrowser, verify } from "./verify.mjs";

const walk = (directory) =>
  readdirSync(directory, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? walk(join(directory, entry.name)) : [join(directory, entry.name)],
  );

const filesOf = (directory) => new Map(walk(directory).map((file) => [relative(directory, file), readFileSync(file)]));

const isPage = (file) => /\.html?$/i.test(file) && !file.split(sep).includes("site_libs");

const isImage = (file) => /\.(png|jpe?g|webp|avif)$/i.test(file);

export function changedPages(left, right) {
  const [before, after] = [left, right].map(filesOf);
  const pages = [...after.keys()].filter(isPage);
  const others = [...after.keys()].filter((file) => !isPage(file) && !isImage(file));
  const isSame = (file) => before.has(file) && after.has(file) && before.get(file).equals(after.get(file));
  const changed = [...new Set([...before.keys(), ...after.keys()])].filter((file) => !isSame(file));
  const images = changed.filter((file) => isImage(file) && after.has(file)).map((file) => basename(file));
  const mentions = (files, name) => files.filter((file) => after.get(file).includes(name));
  const reachesEveryPage =
    changed.some((file) => !isPage(file) && !isImage(file)) ||
    images.some((name) => !mentions(pages, name).length || mentions(others, name).length);
  if (reachesEveryPage) return pages;
  return pages.filter((page) => changed.includes(page) || images.some((name) => after.get(page).includes(name)));
}

export async function compareSite(original, optimized, { lossy = false, level, only } = {}) {
  const roots = { original: resolve(original), optimized: resolve(optimized) };
  const pages = walk(roots.original)
    .map((file) => relative(roots.original, file))
    .filter((file) => isPage(file) && (!only || only.includes(file)))
    .sort();
  if (!pages.length) return [`${original} has no pages`];
  const problems = await Promise.all(pages.map(async (page) => {
    const optimizedPage = join(roots.optimized, page);
    if (!existsSync(optimizedPage)) return [`${page}: missing`];
    const report = await verify(join(roots.original, page), optimizedPage, { roots, lossy, level });
    return report.flatMap(({ scenario, issues }) => issues.map((issue) => `${page}: ${scenario}: ${issue}`));
  }));
  console.log(`${problems.filter((found) => !found.length).length} of ${pages.length} pages match`);
  return problems.flat();
}

if (process.argv[1]?.endsWith("site.mjs")) {
  const [original, optimized] = process.argv.slice(2).filter((arg) => !arg.startsWith("--"));
  if (!original || !optimized) {
    console.error("usage: node verify/site.mjs <original-directory> <optimized-directory> [--lossy]");
    process.exit(2);
  }
  const problems = await compareSite(original, optimized, { lossy: process.argv.includes("--lossy") });
  await closeBrowser();
  for (const problem of problems) console.log(problem.slice(0, 300));
  process.exit(problems.length ? 1 : 0);
}
