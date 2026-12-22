import test from "node:test";
import assert from "node:assert/strict";
import { dealer } from "./shard.mjs";

test("every test belongs to exactly one shard and the shards differ by at most one test", () => {
  for (const total of [1, 2, 3, 6]) {
    const shards = Array.from({ length: total }, (_, at) => dealer(at + 1, total));
    const counts = new Array(total).fill(0);
    for (let registered = 0; registered < 500; registered++) {
      const owners = shards.map((isMine) => isMine());
      assert.equal(owners.filter(Boolean).length, 1);
      counts[owners.indexOf(true)] += 1;
    }
    assert.ok(Math.max(...counts) - Math.min(...counts) <= 1);
  }
});
