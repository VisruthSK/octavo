import assert from "node:assert/strict";
import test from "node:test";
import { imbalance, refreshCosts } from "./refresh-costs.mjs";

const upstream = ["a", "b"].map((id) => ({ id }));
const handWritten = ["c", "d", "e", "f"].map((id) => ({ id, bytes: 1024 }));
const measuredEngine = { a: 100, b: 100, c: 50, d: 50, e: 50, f: 50 };
const measured = Object.fromEntries(Object.entries(measuredEngine).map(([id, seconds]) => [id, { chromium: seconds }]));

test("a table that predicts the real costs leaves the shards balanced", () => {
  const costs = Object.fromEntries(Object.entries(measuredEngine).map(([id, seconds]) => [id, { chromium: seconds }]));
  assert.ok(imbalance({ handWritten, upstream, measured, costs, count: 2, engine: "chromium" }) <= 0.1);
});

test("a table that mispredicts the real costs shows up as imbalance", () => {
  const costs = { a: { chromium: 10 }, b: { chromium: 10 }, c: { chromium: 400 }, d: { chromium: 10 }, e: { chromium: 10 }, f: { chromium: 10 } };
  assert.ok(imbalance({ handWritten, upstream, measured, costs, count: 2, engine: "chromium" }) > 0.1);
});

test("a balanced engine keeps its table and an unbalanced one adopts the measured costs", () => {
  const good = Object.fromEntries(Object.entries(measuredEngine).map(([id, seconds]) => [id, { chromium: seconds }]));
  const noisy = Object.fromEntries(Object.entries(measured).map(([id, { chromium }]) => [id, { chromium: chromium + 4 }]));
  const kept = refreshCosts({ previous: good, measured: noisy, handWritten, upstream, counts: { chromium: 2, firefox: 0, webkit: 0 } });
  assert.deepStrictEqual(kept.unbalanced, []);
  assert.deepStrictEqual(kept.table, good);

  const bad = { a: { chromium: 10 }, b: { chromium: 10 }, c: { chromium: 400 }, d: { chromium: 10 }, e: { chromium: 10 }, f: { chromium: 10 } };
  const adopted = refreshCosts({ previous: bad, measured, handWritten, upstream, counts: { chromium: 2, firefox: 0, webkit: 0 }, weight: 1 });
  assert.deepStrictEqual(adopted.unbalanced, ["chromium"]);
  assert.deepStrictEqual(adopted.table.c, { chromium: 50 });
});
