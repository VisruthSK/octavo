import test from "node:test";
import assert from "node:assert/strict";
import { formatSizes, mergeSizes, readSizes, sizeChanges, sizeProblem } from "./sizes.mjs";

const row = (outBytes, extra = {}) => ({ id: "deck", category: "quarto", level: "serve", outBytes, excluded: null, ...extra });
const sizes = { deck: { serve: 10_000 } };

test("growth above half a percent is a problem and anything up to it is not", () => {
  assert.equal(sizeProblem(row(10_050), sizes), null);
  assert.match(sizeProblem(row(10_051), sizes), /grew \+0\.51% over its baseline, from 10000 to 10051 bytes/);
  assert.equal(sizeProblem(row(5_000), sizes), null);
});

test("a document or level without a baseline is a problem", () => {
  assert.match(sizeProblem(row(10, { id: "new" }), sizes), /no size baseline/);
  assert.match(sizeProblem(row(10, { level: "exact" }), sizes), /no size baseline/);
});

test("a run that produced no output is left to the outcome check", () => {
  assert.equal(sizeProblem(row(null), {}), null);
  assert.equal(sizeProblem(row(10, { excluded: "not self-contained" }), {}), null);
});

test("changes are totalled per category and level", () => {
  assert.deepEqual(sizeChanges([row(11_000), row(5, { id: "new" })], sizes), [
    { name: "quarto / serve", documents: 1, baseline: 10_000, current: 11_000, change: "+10.00%" },
  ]);
});

test("an update replaces the measured levels and keeps the rest", () => {
  const merged = mergeSizes({ deck: { serve: 1, exact: 2 }, other: { serve: 3 } }, [row(9)]);
  assert.deepEqual(merged, { deck: { serve: 9, exact: 2 }, other: { serve: 3 } });
  assert.deepEqual(JSON.parse(formatSizes(merged)), merged);
});

test("the committed baseline is in the format the update command writes", () => {
  const committed = readSizes();
  assert.ok(Object.keys(committed).length > 0);
  assert.deepEqual(Object.keys(committed), Object.keys(committed).toSorted());
});
