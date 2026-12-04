import assert from "node:assert/strict";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import { buildCosts, COST_STEP, costOf, DEFAULT_FALLBACK_COST, mergeCosts, readCosts } from "./costs.mjs";

test("readCosts reads the committed costs table with a cost for every engine", () => {
  const table = readCosts();
  assert.equal(typeof table, "object");
  for (const id of ["quarto-cli-crossrefs-all", "quarto-cli-syntax-test", "two-thousand-paragraphs"]) {
    for (const engine of ["chromium", "firefox", "webkit"]) {
      assert.ok(Number.isInteger(table[id][engine]) && table[id][engine] > 0, `${id} ${engine}`);
    }
  }
});

test("costOf uses costs table and documented fallbacks", () => {
  const costs = { known: { chromium: 42, firefox: 52, webkit: 62 }, legacy: 99 };
  assert.equal(costOf("known", costs, "chromium"), 42);
  assert.equal(costOf("known", costs, "firefox"), 52);
  assert.equal(costOf("known", costs, "webkit"), 62);
  assert.equal(costOf({ id: "known" }, costs, "webkit"), 62);
  assert.equal(costOf("legacy", costs), 99);
  assert.equal(costOf("missing", costs), DEFAULT_FALLBACK_COST);
  assert.equal(costOf({ id: "missing", bytes: 4096 }, costs), 4);
  assert.equal(costOf({ id: "missing" }, costs), DEFAULT_FALLBACK_COST);
});

test("buildCosts sums every capture phase of every scenario per document and engine and skips documents with no measured capture", () => {
  const tmpDir = join(import.meta.dirname, ".tmp-test-costs");
  rmSync(tmpDir, { recursive: true, force: true });
  const report = (rows) => JSON.stringify(rows);
  const row = (id, ...scenarioPhases) => ({ id, scenarios: scenarioPhases.map((phases) => ({ metrics: { phases } })) });
  for (const [engine, rows] of Object.entries({
    chromium: [row("doc-a", { "original: goto": 1000, "optimized: goto": 500 }, { "original: goto": 2500 }), row("doc-b", {})],
    firefox: [row("doc-a", { "original: goto": 4000 })],
  })) {
    mkdirSync(join(tmpDir, `engines-${engine}-1`), { recursive: true });
    writeFileSync(join(tmpDir, `engines-${engine}-1`, "report.json"), report(rows));
  }
  const table = buildCosts(tmpDir);
  assert.deepStrictEqual(table["doc-a"], { chromium: 4, firefox: 4 });
  assert.equal(table["doc-b"], undefined);
  rmSync(tmpDir, { recursive: true, force: true });
});

test("mergeCosts blends measured seconds into the previous table, rounds to coarse steps and keeps the rest", () => {
  const previous = { a: { chromium: 100, firefox: 40 }, b: { chromium: 10 }, old: { webkit: 7 } };
  const measured = { a: { chromium: 203, webkit: 52 }, c: { firefox: 9 } };
  assert.deepStrictEqual(mergeCosts(previous, measured, 0.5), {
    a: { chromium: 150, firefox: 40, webkit: 50 },
    b: { chromium: 10 },
    c: { firefox: COST_STEP },
    old: { webkit: 7 },
  });
  assert.deepStrictEqual(mergeCosts(previous, measured).a, { chromium: 200, firefox: 40, webkit: 50 });
  assert.deepStrictEqual(previous.a, { chromium: 100, firefox: 40 });
});

test("a small change in measured seconds leaves the merged table unchanged", () => {
  const previous = { a: { chromium: 120, firefox: 60 }, b: { webkit: 30 } };
  const noisy = { a: { chromium: 124, firefox: 57 }, b: { webkit: 33 } };
  assert.deepStrictEqual(mergeCosts(previous, noisy, 0.5), previous);
});
