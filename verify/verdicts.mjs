import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
export const directory = join(root, "corpus", ".cache", "verdicts");

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

const IMPORT = /(?:\bfrom|\bimport)\s*\(?\s*"(\.{1,2}\/[^"]+)"/g;

const importsOf = (path, found = new Set()) => {
  if (found.has(path)) return found;
  found.add(path);
  for (const [, target] of readFileSync(path, "utf8").matchAll(IMPORT)) importsOf(join(dirname(path), target), found);
  return found;
};

export const verifierSources = (folder = folderOf()) =>
  [...importsOf(join(folder, "verify.mjs")), join(folder, "corpus.mjs"), join(folder, "package-lock.json")]
    .map((path) => relative(folder, path).replaceAll("\\", "/"))
    .sort();

const folderOf = () => join(root, "verify");

const hashVerifier = (folder) => {
  const hash = createHash("sha256");
  for (const name of verifierSources(folder)) {
    hash.update(name);
    hash.update(readFileSync(join(folder, name)));
  }
  return hash.digest("hex");
};

let remembered = null;

export const verifierHash = (folder = folderOf()) => {
  if (folder !== folderOf()) return hashVerifier(folder);
  remembered ??= hashVerifier(folder);
  return remembered;
};

export const verdictKey = ({ original, optimized, level, verifier, browser, version }) =>
  sha256([original, optimized, level, verifier, browser, version].join("\n"));

export const shouldRevalidate = (key, percent) => {
  if (!Number.isFinite(percent) || percent < 0 || percent > 100) throw new RangeError("revalidate must be between 0 and 100");
  return Number.parseInt(key.slice(0, 8), 16) % 100 < percent;
};

export const readVerdict = (key, folder = directory) => {
  const file = join(folder, `${key}.json`);
  if (!existsSync(file)) return null;
  try {
    const verdict = JSON.parse(readFileSync(file, "utf8"));
    return verdict.key === key ? verdict : null;
  } catch {
    return null;
  }
};

export const writeVerdict = (key, verdict, folder = directory) => {
  mkdirSync(folder, { recursive: true });
  writeFileSync(join(folder, `${key}.json`), `${JSON.stringify({ key, ...verdict }, null, 2)}\n`);
};

export const revalidateVerdict = async (key, cached, verify, folder = directory) => {
  const fresh = await verify();
  if (fresh !== cached) {
    unlinkSync(join(folder, `${key}.json`));
    throw new Error(`cached browser verdict disagrees for ${key}: cached ${cached}, fresh ${fresh}`);
  }
  return fresh;
};

export const readIdentity = (folder = directory) => {
  const file = join(folder, "browser.json");
  if (!existsSync(file)) return null;
  try {
    return JSON.parse(readFileSync(file, "utf8"));
  } catch {
    return null;
  }
};

export const writeIdentity = (identity, folder = directory) => {
  mkdirSync(folder, { recursive: true });
  writeFileSync(join(folder, "browser.json"), `${JSON.stringify(identity, null, 2)}\n`);
};
