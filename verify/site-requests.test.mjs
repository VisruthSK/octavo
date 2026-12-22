import { after } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { closeBrowser, verify } from "./verify.mjs";
import { sharded } from "./shard.mjs";

after(closeBrowser);

const code = 'document.body.dataset.ready = "yes";';

const siteOf = (body, files = {}) => {
  const root = mkdtempSync(join(tmpdir(), "octavo-site-requests-"));
  const page = `<!DOCTYPE html><html><head><meta charset="utf-8"><title>t</title></head><body><p>text</p>${body}</body></html>`;
  for (const [name, content] of Object.entries({ "index.html": page, ...files })) {
    mkdirSync(dirname(join(root, name)), { recursive: true });
    writeFileSync(join(root, name), content);
  }
  return root;
};

const compare = async (original, optimized) => {
  const report = await verify(join(original, "index.html"), join(optimized, "index.html"), { roots: { original, optimized }, only: ["desktop-light"] });
  return report.flatMap(({ issues }) => issues);
};

const inline = siteOf(`<script>${code}</script>`);

sharded("a script moved into a local file of the site matches", async () => {
  const moved = siteOf('<script src="shared/a.js"></script>', { "shared/a.js": code });
  assert.deepEqual(await compare(inline, moved), []);
});

sharded("a local file that the optimized site lacks is reported", async () => {
  const broken = siteOf(`<script>${code}</script><script src="shared/a.js"></script>`);
  const issues = await compare(inline, broken);
  assert.ok(issues.some((issue) => issue.includes("http://localhost/shared/a.js")), JSON.stringify(issues));
});
