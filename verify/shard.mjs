import test from "node:test";
import { createHash } from "node:crypto";
import { engineName } from "./engines/index.mjs";

export const shardOf = (key, total) => createHash("sha256").update(key).digest().readUInt32BE(0) % total;

const [index, total] = (process.env.OCTAVO_TEST_SHARD ?? "1/1").split("/").map(Number);

export const inShard = (key) => shardOf(key, total) === index - 1;

export const sharded = (name, ...rest) => (inShard(name) ? test(name, ...rest) : test.skip(name));

export const independent = (name, ...rest) => (engineName() === engineName({}) ? sharded(name, ...rest) : test.skip(name));
