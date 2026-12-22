import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { changedPages } from "./site.mjs";

const site = {
  "index.html": '<img src="a.png">',
  "about.html": "<p>text</p>",
  "a.png": "one",
  "b.png": "one",
  "site_libs/style.css": "body { background: url(b.png) }",
};

const written = (files) => {
  const folder = mkdtempSync(join(tmpdir(), "changed-pages-"));
  for (const [name, content] of Object.entries(files)) {
    mkdirSync(dirname(join(folder, name)), { recursive: true });
    writeFileSync(join(folder, name), content);
  }
  return folder;
};

const changedBy = (changes) => changedPages(written(site), written({ ...site, ...changes })).sort();

test("an unchanged site has no changed pages", () => {
  assert.deepEqual(changedBy({}), []);
});

test("a changed page or an image it shows selects that page alone", () => {
  assert.deepEqual(changedBy({ "about.html": "<p>new</p>" }), ["about.html"]);
  assert.deepEqual(changedBy({ "a.png": "two" }), ["index.html"]);
});

test("a changed shared file, or an image used by one, selects every page", () => {
  assert.deepEqual(changedBy({ "site_libs/style.css": "body {}" }), ["about.html", "index.html"]);
  assert.deepEqual(changedBy({ "b.png": "two" }), ["about.html", "index.html"]);
});
