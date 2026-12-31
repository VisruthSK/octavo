import { existsSync, readdirSync } from "node:fs";
import { basename, join, relative, resolve, sep } from "node:path";
import { closeBrowser, verify } from "./verify.mjs";

const walk = (directory) =>
  readdirSync(directory, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? walk(join(directory, entry.name)) : [join(directory, entry.name)],
  );

export async function compareSite(original, optimized, { lossy = false, level } = {}) {
  const roots = { original: resolve(original), optimized: resolve(optimized) };
  const pages = walk(roots.original)
    .filter((file) => /\.html?$/i.test(file) && !file.split(sep).includes("site_libs"))
    .map((file) => relative(roots.original, file))
    .sort();
  if (!pages.length) return [`${original} has no pages`];
  const problems = await Promise.all(pages.map(async (page) => {
    const optimizedPage = join(roots.optimized, page);
    if (!existsSync(optimizedPage)) return [`${page}: missing`];
    const report = await verify(join(roots.original, page), optimizedPage, { roots, lossy, level });
    return report.flatMap(({ scenario, issues }) => issues.map((issue) => `${page}: ${scenario}: ${issue}`));
  }));
  console.log(`${basename(optimized)}: ${problems.filter((found) => !found.length).length} of ${pages.length} pages match`);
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
