import test from "node:test";
import { engineName } from "./engines/index.mjs";

export const dealer = (index, total) => {
  let dealt = 0;
  return () => dealt++ % total === index - 1;
};

const [index, total] = (process.env.OCTAVO_TEST_SHARD ?? "1/1").split("/").map(Number);

const isMine = dealer(index, total);

export const sharded = (name, ...rest) => (isMine() ? test(name, ...rest) : test.skip(name));

export const independent = (name, ...rest) => (engineName() === engineName({}) ? sharded(name, ...rest) : test.skip(name));
