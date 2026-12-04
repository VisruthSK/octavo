import { costOf } from "./costs.mjs";

const idOf = (item) => (typeof item === "string" ? item : (item?.id ?? ""));

const byCostDescending = (costs, engine) => (a, b) => {
  const difference = costOf(b, costs, engine) - costOf(a, costs, engine);
  if (difference !== 0) return difference;
  return idOf(a) < idOf(b) ? -1 : idOf(a) > idOf(b) ? 1 : 0;
};

const place = (items, bins, costs, engine) => {
  for (const item of [...items].sort(byCostDescending(costs, engine))) {
    let lightest = bins[0];
    for (const bin of bins) {
      if (bin.cost < lightest.cost) lightest = bin;
    }
    lightest.items.push(item);
    lightest.cost += costOf(item, costs, engine);
  }
};

const emptyBins = (count) => Array.from({ length: count }, () => ({ cost: 0, items: [] }));

export function assign(ids, costs = {}, count = 1, engine = "chromium") {
  if (!count || count <= 1) return [ids.slice()];
  const bins = emptyBins(count);
  place(ids, bins, costs, engine);
  return bins.map((bin) => bin.items);
}

export function assignAfter(items, loaded, costs = {}, count = 1, engine = "chromium") {
  if (!count || count <= 1) return [items.slice()];
  const bins = assign(loaded, costs, count, engine).map((existing) => ({
    cost: existing.reduce((sum, item) => sum + costOf(item, costs, engine), 0),
    items: [],
  }));
  place(items, bins, costs, engine);
  return bins.map((bin) => bin.items);
}

export function shardSlice(items, shard, costs = {}, engine = shard?.engine ?? "chromium") {
  if (!shard || !shard.count || shard.count <= 1) return items;
  const shards = assign(items, costs, shard.count, engine);
  return shards[shard.index] ?? [];
}

export function shardSliceAfter(items, loaded, shard, costs = {}, engine = shard?.engine ?? "chromium") {
  if (!shard || !shard.count || shard.count <= 1) return items;
  return assignAfter(items, loaded, costs, shard.count, engine)[shard.index] ?? [];
}

export function assignShards(items, count, costs = {}, engine = "chromium") {
  return assign(items, costs, count, engine);
}
