import { createServer } from "node:http";
import { readFile, stat } from "node:fs/promises";
import { extname, join, normalize, resolve } from "node:path";
import { PNG } from "pngjs";
import { differences } from "./compare.mjs";
import { launch } from "./engines/index.mjs";

const types = {
  ".html": "text/html",
  ".js": "text/javascript",
  ".mjs": "text/javascript",
  ".css": "text/css",
  ".json": "application/json",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".webp": "image/webp",
  ".woff2": "font/woff2",
  ".woff": "font/woff",
  ".ttf": "font/ttf",
};

function serve(directory) {
  const root = resolve(directory);
  const server = createServer(async (request, response) => {
    const path = normalize(decodeURIComponent(new URL(request.url, "http://x").pathname));
    let file = join(root, path);
    try {
      if ((await stat(file)).isDirectory()) file = join(file, "index.html");
      const body = await readFile(file);
      response.writeHead(200, { "content-type": types[extname(file)] ?? "application/octet-stream" });
      response.end(body);
    } catch {
      response.writeHead(404).end();
    }
  });
  return new Promise((done) => server.listen(0, "127.0.0.1", () => done({ server, port: server.address().port })));
}

const FOUND = ".aa-Item";
const NOTHING_FOUND = ".quarto-search-no-results:not(.no-query)";

const isPanelRounded = () => {
  const panel = document.querySelector("#quarto-search-results .aa-Panel");
  return !panel || Number.isInteger(parseFloat(panel.style.top));
};

async function search(browser, port, { page: path, query, found }) {
  const context = await browser.newContext({ viewport: { width: 1200, height: 800 }, reducedMotion: "reduce" });
  try {
    const page = await context.newPage();
    const problems = [];
    page.on("pageerror", (error) => problems.push(`error: ${error.message}`));
    page.on("console", (message) => message.type() === "error" && problems.push(`console: ${message.text()}`));
    page.on("response", (response) => response.status() >= 400 && problems.push(`${response.status()} ${new URL(response.url()).pathname}`));
    await page.goto(`http://127.0.0.1:${port}/${path}`, { waitUntil: "load" });
    await page.locator("#quarto-search .aa-DetachedSearchButton, #quarto-search .aa-Input").first().click();
    await page.locator(".aa-Input").first().fill(query);
    await page.locator(found ? FOUND : NOTHING_FOUND).first().waitFor();
    await page.waitForFunction(isPanelRounded);
    await page.evaluate(() => document.fonts.ready);
    const results = await page.locator(FOUND).evaluateAll((items) => items.map((item) => item.textContent.replace(/\s+/g, " ").trim()));
    return { results, problems, screenshot: PNG.sync.read(await page.screenshot({ animations: "disabled" })) };
  } finally {
    await context.close();
  }
}

const ROUNDS = 3;

async function compareQuery(browser, ports, wanted) {
  const [before, after] = await Promise.all(ports.map((port) => search(browser, port, wanted)));
  const problems = after.problems.filter((problem) => !before.problems.includes(problem));
  if (Boolean(before.results.length) !== wanted.found) problems.push(`the original found ${before.results.length} results`);
  if (JSON.stringify(before.results) !== JSON.stringify(after.results)) problems.push(`results ${JSON.stringify(before.results)} vs ${JSON.stringify(after.results)}`);
  const { count, where } = differences(before.screenshot, after.screenshot);
  if (count) problems.push(`${count} pixels differ${where}`);
  return problems.map((problem) => `search for ${wanted.query} on ${wanted.page}: ${problem}`);
}

export async function compareSearch(original, optimized, queries) {
  const browser = await launch();
  const servers = await Promise.all([serve(original), serve(optimized)]);
  try {
    const ports = servers.map(({ port }) => port);
    const problems = [];
    for (const wanted of queries) {
      let found = [];
      for (let round = 0; round < ROUNDS; round++) {
        found = await compareQuery(browser, ports, wanted);
        if (!found.length) break;
      }
      problems.push(...found);
    }
    console.log(`${queries.length} searches compared`);
    return problems;
  } finally {
    for (const { server } of servers) server.close();
    await browser.close();
  }
}
