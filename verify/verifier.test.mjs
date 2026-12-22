import { after, describe } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { scenariosFor } from "./capture.mjs";
import { closeBrowser, verify, verifyLevels, withTimeout, selfDifference } from "./verify.mjs";
import { checksOf, engine, engineNames, launch } from "./engines/index.mjs";
import { focus } from "./engines/pointer.mjs";
import { sharded } from "./shard.mjs";

after(closeBrowser);

const directory = mkdtempSync(join(tmpdir(), "octavo-verifier-"));

sharded("a page that never settles times out and is closed", async () => {
  let closed = false;
  await assert.rejects(
    withTimeout(() => new Promise(() => {}), 1, async () => { closed = true; }),
    /comparison timed out/,
  );
  assert.equal(closed, true);
});

const page = (style, body = '<h1>Title</h1><ul><li>one</li><li>two</li></ul><a class="link" href="#x">link</a><input placeholder="name"><div class="box"></div>') =>
  `<!DOCTYPE html><html><head><meta charset="utf-8"><title>t</title><style>${style}</style></head><body>${body}</body></html>`;

const base = [
  "body{margin:8px;font:16px sans-serif}",
  ".box{width:50px;height:50px;background:rgb(10,20,30);animation:slide 2s infinite}",
  "@keyframes slide{from{margin-left:0}to{margin-left:100px}}",
  "a.link{color:rgb(0,0,200)}",
  "a.link{transition:color 2s}",
  "a.link:hover{color:rgb(200,0,0)}",
  "a.link:focus{color:rgb(0,200,0)}",
  "a.link:active{color:rgb(200,200,0)}",
  "@media (max-width:500px){h1{font-size:12px}}",
  "@media (min-width:700px) and (max-width:900px){h1{font-size:40px}}",
  "@media (prefers-color-scheme:dark){body{background:rgb(0,0,0);color:rgb(255,255,255)}}",
  "@media print{.box{display:none}}",
  "li::marker{color:rgb(255,0,0)}",
  "input::placeholder{color:rgb(0,128,0)}",
  "@media (prefers-reduced-motion:reduce){h1{letter-spacing:2px}}",
].join("");
const changedPlaceholderColor = engine.placeholderStyle ? "rgb(0,128,1)" : "rgb(200,0,0)";

let written = 0;

const write = (name, html) => {
  const file = join(directory, `${name}-${written++}.html`);
  writeFileSync(file, html);
  return file;
};

const scenariosFailing = async (original, changed, only) =>
  (await verify(write("original", original), write("changed", changed), { only }))
    .filter(({ issues }) => issues.length)
    .map(({ scenario }) => scenario);

sharded("an identical copy passes every scenario", async () => {
  assert.deepEqual(await scenariosFailing(page(base), page(base)), []);
});

sharded(`the self-test runs in ${engine.label}`, () => {
  assert.ok(engineNames.includes(engine.name));
});

sharded("every forced state is applied on every engine", async () => {
  const report = await verify(write("original", page(base)), write("changed", page(base)));
  for (const { scenario, checks } of report) {
    if (scenario === "motion" || scenario === "no-js") continue;
    assert.deepEqual(checksOf(checks), [], scenario);
  }
});

sharded("active state is checked on a target below the initial viewport", async () => {
  const scrolled = page("button:active{color:red}", '<div style="height:1400px"></div><button>Press</button>');
  const report = await verify(write("scrolled-original", scrolled), write("scrolled-optimized", scrolled), { only: ["desktop-light"] });
  assert.equal(report[0].checks.active, report[0].checks.elements);
});

const breakages = [
  ["a dropped keyframes rule", (css) => css.replace("@keyframes slide{from{margin-left:0}to{margin-left:100px}}", ""), "motion"],
  ["a changed animation duration", (css) => css.replace("2s infinite", "3s infinite"), "motion"],
  ["a dropped hover rule", (css) => css.replace("a.link:hover{color:rgb(200,0,0)}", ""), "desktop-light"],
  ["a dropped focus rule", (css) => css.replace("a.link:focus{color:rgb(0,200,0)}", ""), "desktop-light"],
  ["a dropped active rule", (css) => css.replace("a.link:active{color:rgb(200,200,0)}", ""), "desktop-light"],
  ["a dropped mobile media rule", (css) => css.replace("@media (max-width:500px){h1{font-size:12px}}", ""), "mobile"],
  ["a dropped tablet media rule", (css) => css.replace("@media (min-width:700px) and (max-width:900px){h1{font-size:40px}}", ""), "tablet"],
  ["a dropped dark rule", (css) => css.replace("@media (prefers-color-scheme:dark){body{background:rgb(0,0,0);color:rgb(255,255,255)}}", ""), "desktop-dark"],
  ["a dropped print rule", (css) => css.replace("@media print{.box{display:none}}", ""), "print"],
  ["a changed marker colour", (css) => css.replace("li::marker{color:rgb(255,0,0)}", "li::marker{color:rgb(255,0,1)}"), "desktop-light"],
  ["a changed placeholder colour", (css) => css.replace("input::placeholder{color:rgb(0,128,0)}", `input::placeholder{color:${changedPlaceholderColor}}`), "desktop-light"],
  ["a dropped reduced-motion rule", (css) => css.replace("@media (prefers-reduced-motion:reduce){h1{letter-spacing:2px}}", ""), "desktop-light"],
  ["a one-unit colour change", (css) => css.replace("rgb(10,20,30)", "rgb(10,20,31)"), "desktop-light"],
  ["a changed text node", (css) => css, "desktop-light"],
  ["a hundredth-pixel layout change", (css) => css, "desktop-light"],
];

const reducedExclusions = {
  "a dropped keyframes rule": "the reduced sets omit the motion preference",
  "a changed animation duration": "the reduced sets omit the motion preference",
  "a dropped tablet media rule": "the reduced sets omit the tablet viewport",
  "a dropped dark rule": "the reduced sets omit dark color scheme",
  "a dropped print rule": "the reduced sets omit print media",
};

const failingScenarios = (report) => report.filter(({ issues }) => issues.length).map(({ scenario }) => scenario);

const reducedCase = ([name, change]) => {
  const original = page(base);
  if (name === "a changed text node") {
    return [name, original, page(base, "<h1>Title!</h1><ul><li>one</li><li>two</li></ul><a class=\"link\" href=\"#x\">link</a><input placeholder=\"name\"><div class=\"box\"></div>")];
  }
  if (name === "a hundredth-pixel layout change") {
    return [name, page(`${base}.t{width:100px}`, "<div class=\"t\">x</div>"), page(`${base}.t{width:100.02px}`, "<div class=\"t\">x</div>")];
  }
  return [name, original, page(change(base))];
};

const reducedLevels = [...Map.groupBy(["exact", "portable", "archive"], (level) => JSON.stringify(scenariosFor(level))).values()].map(([level]) => level);

describe("reduced scenarios", { concurrency: 4 }, () => {
  for (const [at, breakage] of breakages.entries()) {
    const [name, , expected] = breakage;
    for (const level of reducedLevels) {
      sharded(`the reduced ${level} set preserves the serve-set proof for ${name} outside explicit exclusions`, async () => {
        const covered = scenariosFor(level).some((scenario) => scenario.name === expected);
        assert.equal(covered, !reducedExclusions[name], reducedExclusions[name] ?? `${level} omits ${expected}`);
        if (!covered) return;
        const [, original, optimized] = reducedCase(breakage);
        const report = await verify(write(`reduced-${at}-original`, original), write(`reduced-${at}-changed`, optimized), { level, only: [expected] });
        assert.deepEqual(failingScenarios(report), [expected]);
      });
    }
  }
});

const loaderBreakages = [
  ["blob corrupted", "window.target.textContent='restored'", "window.target.textContent='corrupted'"],
  ["wrong script order", "window.order.push('first');window.order.push('second');window.target.textContent=window.order.join('-')", "window.order.push('second');window.order.push('first');window.target.textContent=window.order.join('-')"],
  ["loader missing", "window.target.textContent='loaded'", ""],
  ["deferred script moved", "window.ready=true;window.target.textContent='ready'", "window.target.textContent=window.ready?'ready':'early';window.ready=true"],
];

const loaderShell = (script) => page("body{margin:8px}", `<h1 id="target">initial</h1><script>window.target=document.getElementById('target');window.order=[];${script}</script>`);

describe("loader breakages", { concurrency: 4 }, () => {
  for (const [at, [name, expected, changed]] of loaderBreakages.entries()) {
    for (const level of reducedLevels) {
      sharded(`the ${level} scenarios catch the loader restoration breakage: ${name}`, async () => {
        const originalFile = write(`loader-${at}-${level}-original`, loaderShell(expected));
        const changedFile = write(`loader-${at}-${level}-changed`, loaderShell(changed));
        assert.ok(failingScenarios(await verify(originalFile, changedFile, { level, only: ["desktop-light"] })).length, `${name} escaped ${level}`);
      });
    }
  }
});

const caughtByDedicatedTests = new Set(["a changed text node", "a hundredth-pixel layout change"]);

describe("breakages", { concurrency: 4 }, () => {
  for (const [name, change, expected] of breakages.filter(([name]) => !caughtByDedicatedTests.has(name))) {
    sharded(`${name} is caught in ${expected}`, async () => {
      const failing = await scenariosFailing(page(base), page(change(base)), [expected]);
      assert.ok(failing.includes(expected), `${failing}`);
    });
  }
});

sharded("a changed text node is caught", async () => {
  const failing = await scenariosFailing(page(base), page(base, "<h1>Title!</h1>"), ["desktop-light"]);
  assert.ok(failing.includes("desktop-light"), `${failing}`);
});

sharded("a changed layout by a hundredth of a pixel is caught", async () => {
  const failing = await scenariosFailing(page(base + ".t{width:100.00px}", "<div class=t>x</div>"), page(base + ".t{width:100.02px}", "<div class=t>x</div>"), ["desktop-light"]);
  assert.ok(failing.length > 0);
});

sharded("a script moved from the head into the body is not a difference", async () => {
  const script = "<script>window.ready = true</script>";
  const original = `<!DOCTYPE html><html><head><meta charset="utf-8"><title>t</title><style>${base}</style>${script}</head><body><h1>Title</h1></body></html>`;
  const moved = `<!DOCTYPE html><html><head><meta charset="utf-8"><title>t</title><style>${base}</style></head><body><h1>Title</h1>${script}</body></html>`;
  assert.deepEqual(await scenariosFailing(original, moved), []);
});

sharded("a page that changes on every load differs from itself and a stable page does not", async () => {
  const unstable = page(base, "<h1></h1><script>document.querySelector('h1').textContent = performance.timeOrigin + crypto.randomUUID()</script>");
  assert.equal(await selfDifference(write("self-stable", page(base))), null);
  assert.ok(await selfDifference(write("self-unstable", unstable)));
});

sharded("differences the caller dismisses are not captured again", async () => {
  const original = write("dismissed-original", page(base));
  const changed = write("dismissed-changed", page(base, "<h1>Title!</h1>"));
  const { reports: [[{ issues, metrics }]] } = await verifyLevels(original, [{ level: "archive", path: changed, only: ["no-js"] }], { dismissed: () => true });
  assert.ok(issues.length > 0);
  assert.equal(metrics.recaptures, 0);
});

sharded("a dropped hover rule on a page with only a link is reported", async () => {
  const original = '<!DOCTYPE html><html><head><meta charset="utf-8"><title>t</title><style>a{color:rgb(0,0,200)}a:hover{color:rgb(200,0,0)}</style></head><body><a href="#x">link</a></body></html>';
  const changed = '<!DOCTYPE html><html><head><meta charset="utf-8"><title>t</title><style>a{color:rgb(0,0,200)}</style></head><body><a href="#x">link</a></body></html>';
  const failing = (await verify(write("link-hover-original", original), write("link-hover-changed", changed), { only: ["desktop-light"] }))
    .filter(({ issues }) => issues.length)
    .map(({ scenario }) => scenario);
  assert.ok(failing.includes("desktop-light"), `${failing}`);
});

sharded("a long-lived connection does not stall verification after settling", async () => {
  const hanging = page(
    base,
    '<h1>Long</h1><script>fetch("http://127.0.0.1:1948/stream").catch(() => {});</script>',
  );
  const started = Date.now();
  const report = await verify(write("long-original", hanging), write("long-changed", hanging), { only: ["desktop-light"] });
  assert.deepEqual(failingScenarios(report), []);
  assert.ok(Date.now() - started < 8000, `verification took ${Date.now() - started} ms`);
});

sharded("element with tabindex=-1 reaches the fallback and ends focused with no Tab presses counted", async () => {
  const browser = await launch();
  try {
    const page = await browser.newPage();
    await page.setContent('<div id="target" tabindex="-1">Target</div>');
    let tabPresses = 0;
    const originalPress = page.keyboard.press.bind(page.keyboard);
    page.keyboard.press = async (key, ...args) => {
      if (key === "Tab") tabPresses++;
      return originalPress(key, ...args);
    };
    const element = page.locator("#target");
    const focused = await focus(page, element);
    assert.strictEqual(focused, true);
    assert.strictEqual(tabPresses, 0);
    const isTarget = await element.evaluate((target) => document.activeElement === target);
    assert.strictEqual(isTarget, true);
    await page.close();
  } finally {
    await browser.close();
  }
});

sharded("a page with 3 tabbables never presses more than 5 times", async () => {
  const browser = await launch();
  try {
    const page = await browser.newPage();
    await page.setContent('<button id="b1">1</button><button id="b2">2</button><button id="b3">3</button>');
    let tabPresses = 0;
    const originalPress = page.keyboard.press.bind(page.keyboard);
    page.keyboard.press = async (key, ...args) => {
      if (key === "Tab") tabPresses++;
      return originalPress(key, ...args);
    };
    const element = page.locator("#b3");
    const focused = await focus(page, element);
    assert.strictEqual(focused, true);
    assert.ok(tabPresses <= 5, `pressed ${tabPresses} times (expected <= 5)`);
    await page.close();
  } finally {
    await browser.close();
  }
});

sharded("unchanged result for an element that Tab can reach", async () => {
  const browser = await launch();
  try {
    const page = await browser.newPage();
    await page.setContent('<button id="b1">1</button><button id="target">Target</button>');
    const element = page.locator("#target");
    const focused = await focus(page, element);
    const isTarget = await element.evaluate((target) => document.activeElement === target);
    assert.strictEqual(focused, true);
    assert.strictEqual(isTarget, true);
    await page.close();
  } finally {
    await browser.close();
  }
});
