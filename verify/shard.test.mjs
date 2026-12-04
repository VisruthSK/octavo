import test from "node:test";
import assert from "node:assert/strict";
import { shardOf } from "./shard.mjs";

test("every test name belongs to exactly one shard for each shard count", () => {
  const names = Array.from({ length: 500 }, (_, at) => `test number ${at}`);
  for (const total of [1, 2, 4, 6]) {
    const counts = new Array(total).fill(0);
    for (const name of names) {
      const shard = shardOf(name, total);
      assert.ok(Number.isInteger(shard) && shard >= 0 && shard < total);
      counts[shard] += 1;
    }
    assert.equal(counts.reduce((sum, count) => sum + count, 0), names.length);
    assert.ok(counts.every((count) => count > 0));
  }
});
