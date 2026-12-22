import { spawn } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { cpus, tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { createHash } from "node:crypto";
import { brotliCompressSync, gzipSync, constants } from "node:zlib";
import { documentPath, materialize } from "../corpus/build.mjs";
import { costOf, readCosts } from "../corpus/costs.mjs";
import { shardSlice, shardSliceAfter } from "../corpus/sharding.mjs";
import { renderedPath } from "../corpus/upstream.mjs";
import { rejections } from "../corpus/spec.mjs";
import { readSizes, sizeChanges, sizeProblem } from "../corpus/sizes.mjs";
import { scenariosFor } from "./capture.mjs";
import { engine, engineNotice, checksOf } from "./engines/index.mjs";

const SLOWDOWN_LIMIT = 100;
const SLOWDOWN_RETRIES = 3;
const RATE_FLOOR_BYTES = 256 * 1024;
const STARTUP_ALLOWANCE_MS = 2000;

export const naive = (html) => html.replace(/<!--[\s\S]*?-->/g, "").replace(/>\s+</g, "><").replace(/\s{2,}/g, " ");
export const gzip = (buf) => gzipSync(typeof buf === "string" ? Buffer.from(buf) : buf, { level: 9 }).length;
export const brotli = (buf, quality = 11) => {
  const bytes = typeof buf === "string" ? Buffer.from(buf) : buf;
  return brotliCompressSync(bytes, {
    params: {
      [constants.BROTLI_PARAM_QUALITY]: quality,
      [constants.BROTLI_PARAM_SIZE_HINT]: bytes.length,
    },
  }).length;
};
export const percentile = (sorted, p) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * p))] ?? 0;
export const median = (values) => percentile([...values].sort((a, b) => a - b), 0.5);

export const outcomeOf = ({ code, stdout }, same) => {
  if (code !== 0) return "rejects";
  return /kept the original/.test(stdout) && same ? "keeps" : "optimizes";
};

export const check = (row, expect, result, output, input) => {
  const problems = [];
  const outcome = outcomeOf(result, output === input);
  const lenient = expect.outcome === "accepts" || (row.level === "exact" && expect.outcome === "optimizes");
  const accepted = lenient ? ["optimizes", "keeps"].includes(outcome) : outcome === expect.outcome;
  if (!accepted) problems.push(`expected ${expect.outcome}, got ${outcome}`);
  if (expect.outcome === "rejects" && outcome === "rejects" && !result.stderr.includes(rejections[expect.error])) {
    problems.push(`expected the ${expect.error} error, got: ${result.stderr.trim().slice(0, 120)}`);
  }
  if (outcome !== "rejects" && output.length > input.length) problems.push(`output grew from ${input.length} to ${output.length} bytes`);
  if (row.level === "serve") {
    for (const text of expect.retains ?? []) if (!output.includes(text)) problems.push(`lost required text: ${text.slice(0, 60)}`);
    for (const text of expect.removes ?? []) if (output.includes(text)) problems.push(`kept text that should go: ${text.slice(0, 60)}`);
  }
  return problems;
};

export function computeWireSizes(results, jobMs = Infinity) {
  const produced = results.filter((entry) => entry.outBytes !== null && !entry.excluded);
  const totalBytes = produced.reduce((total, entry) => total + (entry.outBytes ?? 0), 0);
  const budget = Number.isFinite(jobMs) && jobMs > 0 ? jobMs * 0.05 : Infinity;

  const getBytes = (entry) => {
    if (entry.produced !== undefined && entry.produced !== null) {
      return typeof entry.produced === "string" ? Buffer.from(entry.produced) : entry.produced;
    }
    if (entry.output && existsSync(entry.output)) return readFileSync(entry.output);
    return null;
  };

  for (const entry of produced) {
    if (!entry.baselines) entry.baselines = {};
    const bytes = getBytes(entry);
    if (bytes) entry.baselines.gzipOptimized = gzip(bytes);
  }

  let quality = 11;
  let brotliMs = 0;
  let bytesDone = 0;

  for (const entry of produced) {
    const bytes = getBytes(entry);
    if (!bytes) continue;
    const start = process.hrtime.bigint();
    entry.baselines.brotliOptimized = brotli(bytes, 11);
    const ms = Number(process.hrtime.bigint() - start) / 1e6;
    brotliMs += ms;
    bytesDone += bytes.length;
    if (brotliMs > budget || (bytesDone < totalBytes && (brotliMs / bytesDone) * totalBytes > budget)) {
      quality = 9;
      break;
    }
  }

  if (quality === 9) {
    for (const entry of produced) {
      const bytes = getBytes(entry);
      if (!bytes) continue;
      entry.baselines.brotliOptimized = brotli(bytes, 9);
    }
  }

  return quality;
}

export const ignoredArchiveNoJsIssue = (issue) => !issue.startsWith("check incomplete:") && !issue.startsWith("crashed:") && !issue.includes("screenshot missing") && !issue.includes("capture timed out") && !issue.includes("verification deadline reached");

export const dismissedIssue = (level, scenario, issue) => level === "archive" && scenario === "no-js" && ignoredArchiveNoJsIssue(issue);

export const generateReport = formatReport;
export function formatReport(results, options = {}) {
  const {
    tier = "subset",
    selectedCount = results.length,
    levels = ["serve", "archive"],
    browser = false,
    engineNoticeText = "",
    jobs = 1,
    threads = 1,
    timing = { original: 0, optimized: 0, compare: 0, cached: 0, captureCache: { hits: 0, misses: 0 } },
    browserCache = { hits: 0, misses: 0 },
    browserName = "",
    browserChecks = {
      scenarios: new Set(),
      totals: { elements: 0, hover: 0, focus: 0, focusVisible: 0, active: 0 },
      unreachable: {
        original: { elements: 0, hover: 0, focus: 0, focusVisible: 0, active: 0 },
        optimized: { elements: 0, hover: 0, focus: 0, focusVisible: 0, active: 0 },
      },
      unreachableDetails: [],
      screenshotLimits: [],
      degraded: [],
    },
    brotliQuality = 11,
    sizes = {},
  } = options;

  const measured = results.filter((entry) => !entry.excluded);
  const brotliLabel = `q${brotliQuality}`;

  const overall = [...Map.groupBy(
    measured.filter((entry) => entry.outBytes !== null),
    (entry) => entry.level,
  )].map(([level, entries]) => {
    const input = entries.reduce((total, entry) => total + entry.inBytes, 0);
    const output = entries.reduce((total, entry) => total + entry.outBytes, 0);
    const br = entries.reduce((total, entry) => total + (entry.baselines?.brotliOptimized ?? 0), 0);
    const gz = entries.reduce((total, entry) => total + (entry.baselines?.gzipOptimized ?? 0), 0);
    const seconds = entries.reduce((total, entry) => total + entry.ms, 0) / 1000;
    return `| ${level} | ${entries.length} | ${(input / 1048576).toFixed(1)} | ${(output / 1048576).toFixed(1)} | ${(br / 1048576).toFixed(1)} | ${(gz / 1048576).toFixed(1)} | ${((output / input) * 100).toFixed(1)}% | ${seconds.toFixed(1)} | ${(input / 1048576 / seconds).toFixed(2)} |`;
  });

  const categories = Map.groupBy(measured, (entry) => `${entry.category} / ${entry.level}`);
  const kib = (bytes) => (bytes / 1024).toFixed(1);
  const lines = [`# Corpus report`, ``, `Tier ${tier}, ${selectedCount} documents, levels ${levels.join(", ")}, browser ${browser ? engineNoticeText : "off"}. ${jobs} documents at a time, ${threads} threads each.`, ``];
  lines.push(`## Overall by level`, ``, `| Level | Docs | Input MiB | Output MiB | Brotli ${brotliLabel} MiB | Gzip 9 MiB | Output as % of input | Octavo seconds | MiB/s |`, `|---|---|---|---|---|---|---|---|---|`, ...overall, ``);
  if (browser) {
    lines.push(
      `## Browser verification`,
      ``,
      `Scenarios: ${levels.map((level) => `${level}: ${scenariosFor(level).map((scenario) => scenario.name).join(", ")}`).join("; ")}.`,
      ``,
      `| Stage | Seconds |`,
      `|---|---|`,
      `| capture original | ${(timing.original / 1000).toFixed(1)} |`,
      `| capture optimized | ${(timing.optimized / 1000).toFixed(1)} |`,
      `| compare | ${(timing.compare / 1000).toFixed(1)} |`,
      `| cached | ${(timing.cached / 1000).toFixed(1)} |`,
      ``,
      `Verdict cache: ${browserCache.hits} of ${browserCache.hits + browserCache.misses} comparisons served from the cache by ${browserName}.`,
      `Capture cache: ${timing.captureCache.hits} of ${timing.captureCache.hits + timing.captureCache.misses} original captures served from the cache.`,
      ``,
    );
  }
  if (browser) {
    lines.push("## Scenario timings (milliseconds)", "", "| Document | Level | Scenario | Slot wait | Confirmation wait | Recaptures | Capture phases |", "|---|---|---|---:|---:|---:|---|");
    for (const entry of results) for (const item of entry.scenarios ?? []) {
      if (!item.metrics) continue;
      const m = item.metrics;
      lines.push(`| ${entry.id} | ${entry.level} | ${item.scenario} | ${m.slotWait.toFixed(0)} | ${m.confirmationWait.toFixed(0)} | ${m.recaptures} | ${Object.entries(m.phases).map(([phase, ms]) => `${phase}: ${ms.toFixed(0)}`).join(", ")} |`);
    }
    lines.push("");
  }
  lines.push(`| Category / level | Docs | Input KiB | Output KiB | Brotli ${brotliLabel} KiB | Gzip 9 KiB | Median ratio | p50 ms | p95 ms | Naive KiB | Brotli(original) KiB |`);
  lines.push(`|---|---|---|---|---|---|---|---|---|---|---|`);
  for (const [name, entries] of [...categories].sort(([a], [b]) => a.localeCompare(b))) {
    const produced = entries.filter((entry) => entry.outBytes !== null);
    const ratios = produced.map((entry) => entry.inBytes / entry.outBytes);
    const times = entries.map((entry) => entry.ms).sort((a, b) => a - b);
    const sum = (list, pick) => list.reduce((total, entry) => total + pick(entry), 0);
    lines.push(
      `| ${name} | ${entries.length} | ${kib(sum(entries, (e) => e.inBytes))} | ${kib(sum(produced, (e) => e.outBytes))} | ${kib(sum(produced, (e) => e.baselines?.brotliOptimized ?? 0))} | ${kib(sum(produced, (e) => e.baselines?.gzipOptimized ?? 0))} | ${median(ratios).toFixed(2)} | ${percentile(times, 0.5).toFixed(0)} | ${percentile(times, 0.95).toFixed(0)} | ${kib(sum(entries, (e) => e.baselines.naive))} | ${kib(sum(entries, (e) => e.baselines.brotliOriginal))} |`,
    );
  }
  const changes = sizeChanges(results, sizes);
  if (changes.length) {
    lines.push(``, `## Output size against the baseline`, ``, `| Category / level | Docs | Baseline KiB | Output KiB | Change |`, `|---|---|---|---|---|`);
    for (const { name, documents, baseline, current, change } of changes) lines.push(`| ${name} | ${documents} | ${kib(baseline)} | ${kib(current)} | ${change} |`);
  }
  const slowest = [...results].sort((a, b) => b.ms - a.ms).slice(0, 5);
  lines.push(``, `## Slowest`, ...slowest.map((e) => `- ${e.id} (${e.level}): ${e.ms.toFixed(0)} ms for ${kib(e.inBytes)} KiB`));
  const excludedRows = results.filter((entry) => entry.excluded && entry.level === levels[0]);
  const failures = results.filter((entry) => entry.problems.length);
  lines.push(``, `## Excluded (upstream render was not self-contained)`, excludedRows.length ? "" : "None.");
  for (const entry of excludedRows) lines.push(`- ${entry.id}: ${entry.excluded}`);
  lines.push(``, `## Problems`, failures.length ? "" : "None.");
  for (const entry of failures) lines.push(`- ${entry.id} (${entry.level}): ${entry.problems.join("; ")}`);
  if (browser) {
    const limits = [
      ...(engine.placeholderStyle ? [] : [`${engine.label}: computed style for ::placeholder is unavailable; screenshot pixel comparison remains active.`]),
      ...browserChecks.screenshotLimits.map((entry) =>
        `${entry.id} (${entry.scenario}, ${entry.side}, ${entry.label}): screenshot incomplete at ${entry.width}x${entry.height}: ${entry.reason ?? "pixels"} limit ${entry.limit}.`,
      ),
    ];
    lines.push(``, `## Limits`, limits.length ? "" : "None.", ...limits.map((limit) => `- ${limit}`));
  }
  const cachedRows = results.filter((entry) => entry.cached);
  lines.push(``, `## Cached verdicts`, cachedRows.length ? "" : "None.");
  for (const entry of cachedRows) lines.push(`- ${entry.id} (${entry.level}): cached`);
  const total = (timing.original + timing.optimized + timing.compare + timing.cached) / 1000;
  lines.push(
    ``,
    `Total browser verification: ${total.toFixed(1)} s for ${browserCache.hits + browserCache.misses} comparisons (${browserCache.hits} cached) by ${browserName}.`,
  );
  if (browser) {
    const totals = browserChecks.totals;
    lines.push(
      ``,
      `## Browser checks`,
      ``,
      `Engine ${engineNoticeText} compared the scenarios ${[...browserChecks.scenarios].join(", ")}.`,
      `Hover, focus, focus-visible and active states were forced on the first interactive elements in scenarios with scripts, by the engine, with the rules for those states mirrored where the engine cannot force them.`,
      `Checked ${totals.elements} elements: hover applied to ${totals.hover}, focus to ${totals.focus}, focus visible to ${totals.focusVisible}, active to ${totals.active}.`,
      ``,
      `Incomplete checks: ${browserChecks.degraded.length ? browserChecks.degraded.length : "none"}.`,
      ...browserChecks.degraded.map((entry) => `- ${entry.id} (${entry.scenario}, ${entry.side}): ${entry.missing.join(", ")}`),
      `Unreachable elements: original ${browserChecks.unreachable.original.elements}, optimized ${browserChecks.unreachable.optimized.elements}.`,
      `Unreachable states: original ${browserChecks.unreachable.original.hover} hover, ${browserChecks.unreachable.original.focus} focus, ${browserChecks.unreachable.original.focusVisible} focus-visible, ${browserChecks.unreachable.original.active} active; optimized ${browserChecks.unreachable.optimized.hover} hover, ${browserChecks.unreachable.optimized.focus} focus, ${browserChecks.unreachable.optimized.focusVisible} focus-visible, ${browserChecks.unreachable.optimized.active} active.`,
      `Unreachable details: ${browserChecks.unreachableDetails.length ? browserChecks.unreachableDetails.length : "none"}.`,
      ...browserChecks.unreachableDetails.map((entry) => `- ${entry.id} (${entry.scenario}, ${entry.side}): ${entry.details.join("; ")}`),
    );
  }
  return `${lines.join("\n")}\n`;
}

export async function runCorpus() {
  const jobStarted = process.hrtime.bigint();
  const root = resolve(import.meta.dirname, "..");
  const flag = (name, fallback) => {
    const at = process.argv.indexOf(`--${name}`);
    return at < 0 ? fallback : (process.argv[at + 1] ?? fallback);
  };
  const tier = flag("tier", "subset");
  const deadlineMinutes = Number(flag("deadline-minutes", "0"));
  if (!Number.isFinite(deadlineMinutes) || deadlineMinutes < 0) throw new RangeError("deadline-minutes must be a non-negative number");
  const deadlineAt = deadlineMinutes ? Date.now() + deadlineMinutes * 60_000 : Infinity;
  const deadlineReached = () => Date.now() >= deadlineAt;
  const revalidatePercent = Number(flag("revalidate", process.env.CI && tier === "full" ? "5" : "0"));
  const levels = flag("levels", tier === "full" ? "exact,serve,portable,archive" : "exact,serve,archive").split(",");
  const filter = new RegExp(flag("filter", "."));
  const cores = cpus().length;
  const jobs = Number(flag("jobs", Math.max(1, Math.floor(cores / 2))));
  const threads = Math.max(1, Math.floor(cores / jobs));
  const browser = process.argv.includes("--browser");
  const self = process.argv.includes("--self");
  const verdictCache = !self && !process.argv.includes("--no-verdict-cache");
  const captureCache = !self && !process.argv.includes("--no-capture-cache");
  const upstream = !process.argv.includes("--no-upstream");
  const octavoArgs = flag("octavo-args", "").split(/\s+/).filter(Boolean);
  const outDirectory = resolve(flag("out", join(root, "out", "corpus")));

  const built = resolve(flag("binary", join(root, "target", "release", process.platform === "win32" ? "octavo.exe" : "octavo")));
  const scratch = mkdtempSync(join(tmpdir(), "octavo-corpus-"));
  process.on("exit", () => rmSync(scratch, { recursive: true, force: true }));
  const binary = join(scratch, basename(built));
  copyFileSync(built, binary);

  const copied = (input, output) => {
    copyFileSync(input, output);
    return { code: 0, stdout: "", stderr: "", ms: 0 };
  };
  const run = (args) =>
    new Promise((done) => {
      const started = process.hrtime.bigint();
      const child = spawn(binary, args, { stdio: ["ignore", "pipe", "pipe"] });
      let stdout = "";
      let stderr = "";
      child.stdout.on("data", (chunk) => (stdout += chunk));
      child.stderr.on("data", (chunk) => (stderr += chunk));
      child.on("close", (code) => done({ code, stdout, stderr, ms: Number(process.hrtime.bigint() - started) / 1e6 }));
    });

  const pool = async (items, limit, work, unstarted) => {
    const results = new Array(items.length);
    let next = 0;
    await Promise.all(
      Array.from({ length: Math.min(limit, items.length) }, async () => {
        while (next < items.length) {
          const at = next++;
          results[at] = deadlineReached() ? await unstarted(items[at]) : await work(items[at]);
        }
      }),
    );
    return results;
  };

  const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
  const scenarioHash = sha256(Buffer.concat(readdirSync(join(root, "corpus")).filter((name) => name.endsWith(".mjs")).sort().flatMap((name) => [Buffer.from(name), readFileSync(join(root, "corpus", name))])));

  const binaryVersion = (await run(["--version", ...octavoArgs])).stdout.trim();
  const costs = readCosts();
  const [shardPosition, shardCount] = flag("shard", "").split("/").map(Number);
  const shard = shardCount ? { index: shardPosition - 1, count: shardCount } : undefined;
  const allHandWritten = (await materialize())
    .map((row) => ({ ...row, path: documentPath(row.id) }))
    .filter((row) => tier === "full" || row.tier === "subset");
  const selectionFile = join(root, "corpus", "selection.json");
  const allUpstream = (upstream && existsSync(selectionFile)
    ? JSON.parse(readFileSync(selectionFile, "utf8"))
    : []
  )
    .filter((entry) => tier === "full" || entry.tier === tier)
    .map((entry) => ({ ...entry, browser: true, expect: { outcome: "accepts" }, path: renderedPath(entry.id) }));
  const upstreamInShard = shardSlice(allUpstream, shard, costs, engine.name);
  const handWritten = shardSliceAfter(allHandWritten, allUpstream, shard, costs, engine.name);
  const rows = [...handWritten, ...upstreamInShard].sort((a, b) => costOf(b, costs, engine.name) - costOf(a, costs, engine.name) || a.id.localeCompare(b.id));
  const selected = rows.filter((row) => filter.test(row.id));
  rmSync(outDirectory, { recursive: true, force: true });
  mkdirSync(outDirectory, { recursive: true });

  const work = selected.flatMap((row) => levels.map((level) => ({ row, level })));
  const deadlineFailure = ({ row, level }) => {
    const input = row.path;
    const exists = existsSync(input);
    const source = exists ? readFileSync(input, "utf8") : "";
    return {
      id: row.id,
      category: row.category,
      level,
      inBytes: exists ? statSync(input).size : 0,
      outBytes: null,
      ms: 0,
      outcome: "not run",
      baselines: { naive: naive(source).length, brotliOriginal: brotli(source), brotliOptimized: null, gzipOptimized: null },
      problems: [`not processed because the ${deadlineMinutes}-minute verification deadline was reached`],
      excluded: null,
      browser: false,
      input,
      output: join(outDirectory, `${row.id}.${level}.html`),
    };
  };
  const results = await pool(work, jobs, async ({ row, level }) => {
    try {
      const input = row.path;
      const output = join(outDirectory, `${row.id}.${level}.html`);
      if (!existsSync(input)) {
        return {
          id: row.id,
          category: row.category,
          level,
          inBytes: 0,
          outBytes: null,
          ms: 0,
          outcome: "missing",
          baselines: { naive: 0, brotliOriginal: 0, brotliOptimized: null, gzipOptimized: null },
          problems: [`rendered file missing: ${input}`],
          excluded: null,
          browser: false,
          input,
          output,
        };
      }
      const result = self ? copied(input, output) : await run([input, output, "--level", level, "--jobs", String(threads), ...octavoArgs]);
      const source = readFileSync(input, "utf8");
      const produced = result.code === 0 ? readFileSync(output, "utf8") : "";
      const excluded = Boolean(row.source) && result.stderr.includes(rejections["not-self-contained"]);
      const problems = excluded || self ? [] : check({ level }, row.expect, result, produced, source);
      return {
        id: row.id,
        category: row.category,
        level,
        inBytes: statSync(input).size,
        outBytes: result.code === 0 ? statSync(output).size : null,
        ms: result.ms,
        outcome: outcomeOf(result, produced === source),
        baselines: {
          naive: naive(source).length,
          brotliOriginal: brotli(source),
          brotliOptimized: null,
          gzipOptimized: null,
        },
        problems,
        excluded: excluded ? result.stderr.trim().split("\n").at(-1).slice(0, 200) : null,
        browser: row.browser && result.code === 0 && (self || produced !== source),
        input,
        output,
      };
    } catch (err) {
      return {
        id: row.id,
        category: row.category,
        level,
        inBytes: 0,
        outBytes: null,
        ms: 0,
        outcome: "error",
        baselines: { naive: 0, brotliOriginal: 0, brotliOptimized: null, gzipOptimized: null },
        problems: [`exception processing document: ${err?.message || err}`],
        excluded: null,
        browser: false,
        input: row.path,
        output: join(outDirectory, `${row.id}.${level}.html`),
      };
    }
  }, deadlineFailure);

  const sizes = self || octavoArgs.length ? {} : readSizes();
  if (Object.keys(sizes).length) {
    for (const entry of results) {
      const problem = sizeProblem(entry, sizes);
      if (problem) entry.problems.push(problem);
    }
  }

  const timing = { original: 0, optimized: 0, compare: 0, cached: 0, captureCache: { hits: 0, misses: 0 } };
  const browserCache = { hits: 0, misses: 0 };
  let browserName = "";
  const engineTag = engine.tag;
  const browserChecks = {
    scenarios: new Set(),
    totals: { elements: 0, hover: 0, focus: 0, focusVisible: 0, active: 0 },
    unreachable: {
      original: { elements: 0, hover: 0, focus: 0, focusVisible: 0, active: 0 },
      optimized: { elements: 0, hover: 0, focus: 0, focusVisible: 0, active: 0 },
    },
    unreachableDetails: [],
    screenshotLimits: [],
    degraded: [],
  };

  if (browser) {
    const { closeBrowser, pages, verifyLevels } = await import("./verify.mjs");
    const { browserIdentity } = await import("./verify.mjs");
    const { readVerdict, revalidateVerdict, shouldRevalidate, verdictKey, verifierHash, writeVerdict } = await import("./verdicts.mjs");
    const { formatHeartbeat, formatProgress } = await import("./progress.mjs");
    const verifier = verifierHash();
    console.log(`browser: ${engineNotice()}`);
    const identity = await browserIdentity();
    const documents = [...Map.groupBy(results.filter((entry) => entry.browser), (entry) => entry.input).values()];
    const totalLevels = documents.reduce((acc, entries) => acc + entries.length, 0);
    let doneLevels = 0;
    const inFlight = new Map();
    const heartbeat = setInterval(() => {
      if (inFlight.size === 0) return;
      const items = [...inFlight.values()].map((item) => ({
        id: item.id,
        level: item.level,
        seconds: Math.round((Date.now() - item.startedAt) / 1000),
      }));
      console.log(formatHeartbeat(items, documents.length));
    }, 60_000);
    heartbeat.unref?.();
    const shared = new Set(rows.filter((row) => row.tier === "subset").map((row) => row.id));
    const cache = { hits: 0, misses: 0 };
    await Promise.all(documents.map(async (entries) => {
      if (deadlineReached()) {
        cache.misses += entries.length;
        for (const entry of entries) {
          entry.problems.push(`browser comparison not started because the ${deadlineMinutes}-minute verification deadline was reached`);
          doneLevels += 1;
          console.log(formatProgress(doneLevels, totalLevels, entry.id, entry.level, 0, false));
        }
        return;
      }
      const original = entries[0].input;
      const originalBytes = readFileSync(original);
      const plans = [];
      const cachedEntries = [];
      for (const entry of entries) {
        const optimized = sha256(readFileSync(entry.output));
        const key = verdictKey({ original: originalBytes, optimized, level: entry.level, verifier, browser: identity, scenarios: scenarioHash, version: binaryVersion });
        const started = process.hrtime.bigint();
        const verdict = verdictCache ? readVerdict(key) : null;
        timing.cached += Number(process.hrtime.bigint() - started) / 1e6;
        if (verdict) {
          if (!shouldRevalidate(key, revalidatePercent)) {
            entry.cached = true;
            cache.hits += 1;
            cachedEntries.push(entry);
            continue;
          }
          plans.push({ level: entry.level, path: entry.output, key, optimized, revalidate: true });
          cache.hits += 1;
          continue;
        }
        cache.misses += 1;
        plans.push({ level: entry.level, path: entry.output, key, optimized });
      }
      for (const entry of cachedEntries) {
        doneLevels += 1;
        console.log(formatProgress(doneLevels, totalLevels, entry.id, entry.level, 0, true));
      }
      if (!plans.length) return;
      const docId = entries[0].id;
      const docStarted = Date.now();
      inFlight.set(docId, { id: docId, level: plans.map((p) => p.level).join(","), startedAt: docStarted });
      try {
        const measured = await verifyLevels(original, plans.map(({ level, path, optimized }) => ({ level, path, key: optimized })), { deadlineReached, captureCache: captureCache && shared.has(docId), dismissed: dismissedIssue });
        timing.original += measured.timing.original;
        timing.optimized += measured.timing.optimized;
        timing.compare += measured.timing.compare;
        timing.captureCache.hits += measured.timing.captureCache.hits;
        timing.captureCache.misses += measured.timing.captureCache.misses;
        const elapsed = Math.round((Date.now() - docStarted) / 1000);
        for (const [at, plan] of plans.entries()) {
          const entry = entries.find((candidate) => candidate.level === plan.level && candidate.output === plan.path);
          const report = measured.reports[at];
          entry.scenarios = report.map(({ scenario, metrics }) => ({ scenario, metrics }));
          for (const { scenario, checks, optimizedChecks } of report) {
            if (!checks) continue;
            browserChecks.scenarios.add(scenario);
            for (const state of ["elements", "hover", "focus", "focusVisible", "active"]) browserChecks.totals[state] += checks[state] ?? 0;
            for (const [side, captureChecks] of [["original", checks], ["optimized", optimizedChecks]]) {
              if (!captureChecks) continue;
              for (const limit of captureChecks.screenshots?.limits ?? []) {
                browserChecks.screenshotLimits.push({ id: entry.id, scenario, side, ...limit });
              }
              for (const state of ["elements", "hover", "focus", "focusVisible", "active"]) {
                browserChecks.unreachable[side][state] += captureChecks.unreachable?.[state] ?? 0;
              }
              if (captureChecks.unreachable?.details.length) {
                browserChecks.unreachableDetails.push({ id: entry.id, scenario, side, details: captureChecks.unreachable.details });
              }
              const missing = checksOf(captureChecks);
              if (missing.length) browserChecks.degraded.push({ id: entry.id, scenario, side, missing });
            }
          }
          const unfinished = report.some(({ issues }) => issues.some((issue) => issue.includes("verification deadline reached")));
          if (plan.revalidate && !unfinished) {
            try {
              await revalidateVerdict(
                plan.key,
                true,
                async () => report.every(({ scenario, issues }) => issues.every((issue) => dismissedIssue(plan.level, scenario, issue))),
              );
            } catch (error) {
              entry.problems.push(error.message);
            }
          }
          entry.roundedPixels = report.reduce((total, item) => total + item.rounded, 0);
          const issues = [];
          for (const { scenario, issues: found } of report) {
            for (const issue of found) {
              if (dismissedIssue(entry.level, scenario, issue)) continue;
              issues.push(`${engineTag}${scenario}: ${issue}`);
            }
          }
          entry.problems.push(...issues);
          if (!issues.length && verdictCache) {
            writeVerdict(plan.key, {
              level: plan.level,
              original: sha256(originalBytes),
              optimized: plan.optimized,
              verifier,
              browser: identity,
            });
          }
          doneLevels += 1;
          console.log(formatProgress(doneLevels, totalLevels, entry.id, plan.level, elapsed, false));
        }
      } finally {
        inFlight.delete(docId);
      }
    }));
    clearInterval(heartbeat);
    await closeBrowser();
    browserName = identity;
    browserCache.hits = cache.hits;
    browserCache.misses = cache.misses;
  }

  const measured = results.filter((entry) => !entry.excluded);
  const timed = measured.filter((entry) => entry.outBytes !== null);
  const large = timed.filter((entry) => entry.inBytes >= RATE_FLOOR_BYTES);
  const medianRate = Math.max(median(large.map((entry) => entry.ms / entry.inBytes)), 1e-6);
  for (const entry of timed) {
    const allowed = STARTUP_ALLOWANCE_MS + SLOWDOWN_LIMIT * medianRate * entry.inBytes;
    for (let attempt = 0; attempt < SLOWDOWN_RETRIES && entry.ms > allowed && !deadlineReached(); attempt++) {
      const retry = await run([entry.input, entry.output.replace(/.html$/, ".retry.html"), "--level", entry.level, "--jobs", String(cores), ...octavoArgs]);
      entry.ms = Math.min(entry.ms, retry.ms);
    }
    if (entry.ms > allowed) {
      entry.problems.push(`took ${entry.ms.toFixed(0)} ms, over ${SLOWDOWN_LIMIT}x the corpus median rate (${allowed.toFixed(0)} ms allowed)`);
    }
  }

  const totalJobMs = Math.max(Number(process.hrtime.bigint() - jobStarted) / 1e6, results.reduce((total, entry) => total + entry.ms, 0));
  const brotliQuality = computeWireSizes(results, totalJobMs);
  const report = formatReport(results, {
    tier,
    selectedCount: selected.length,
    levels,
    browser,
    engineNoticeText: browser ? engineNotice() : "",
    jobs,
    threads,
    timing,
    browserCache,
    browserName,
    browserChecks,
    brotliQuality,
    sizes,
  });

  writeFileSync(join(outDirectory, "report.md"), report);
  writeFileSync(join(outDirectory, "report.json"), `${JSON.stringify(results.map(({ input, output, ...rest }) => rest), null, 2)}\n`);
  console.log(report);
  const failures = results.filter((entry) => entry.problems.length);
  const verifiedNothing = browser && selected.length > 0 && browserCache.hits + browserCache.misses === 0;
  if (verifiedNothing) console.error(`No browser comparison ran for ${selected.length} selected documents.`);
  process.exit(failures.length || verifiedNothing ? 1 : 0);
}

if (process.argv[1]?.endsWith("corpus.mjs")) {
  await runCorpus();
}
