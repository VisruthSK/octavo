import { after, describe } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { closeBrowser, verify } from "./verify.mjs";
import { engineName } from "./engines/index.mjs";
import { sharded } from "./shard.mjs";
import { baseHtml, mutations, equivalentPairs } from "./adversary/mutations.mjs";

after(closeBrowser);

const manifest = JSON.parse(readFileSync(new URL("./adversary/manifest.json", import.meta.url), "utf8"));
const baseline = manifest[engineName({})];
const { missed, falseAlarms } = baseline;
const scenarios = baseline.scenarios;
const directory = mkdtempSync(join(tmpdir(), "octavo-adversary-test-"));

const write = (name, html) => {
  const file = join(directory, `${name}.html`);
  writeFileSync(file, html);
  return file;
};

const base = baseHtml();

describe("adversary", { concurrency: 4 }, () => {
  for (const m of mutations) {
    sharded(`adversary mutation ${m.id} (${m.name})`, async () => {
      const pair = m.create(base);
      assert.notEqual(pair.original, pair.mutated, `${m.id} changes nothing`);
      const targetScenario = scenarios[m.id] ?? "desktop-light";
      const needsInteract = m.id.startsWith("state-") || m.id.startsWith("script-") || m.id === "css-drop-checked" || m.id === "css-remove-unused-looking-class";
      const report = await verify(write(`${m.id}-orig`, pair.original), write(`${m.id}-mut`, pair.mutated), {
        only: [targetScenario],
        interact: needsInteract,
      });
      const issues = report.flatMap(({ issues }) => issues ?? []);
      if (missed[m.id]) assert.deepEqual(issues, [], `${m.id} is detected now, so remove it from the known misses`);
      else assert.ok(issues.length > 0, `expected ${m.id} to be detected in ${targetScenario}`);
    });
  }

  for (const e of equivalentPairs) {
    sharded(`adversary equivalent ${e.id} (${e.name})`, async () => {
      const pair = e.create(base);
      const report = await verify(write(`${e.id}-orig`, pair.original), write(`${e.id}-eq`, pair.equivalent), {
        only: ["desktop-light"],
      });
      const issues = report.flatMap(({ issues }) => issues ?? []);
      if (falseAlarms[e.id]) assert.ok(issues.some((issue) => issue.includes("dom differs")), `${e.id} raises no alarm now, so remove it from the known false alarms`);
      else assert.equal(issues.length, 0, `expected ${e.id} to produce no issues, got: ${issues.join("; ")}`);
    });
  }
});
