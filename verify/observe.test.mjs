import test from "node:test";
import assert from "node:assert/strict";
import { engine } from "./engines/index.mjs";

const html = `
<style>
:root{--theme:#123;--size:3px}
.custom{--size:9px;--only-here:1;color:var(--theme)}
li::marker{color:red}
p::before{content:"a"}
input::placeholder{color:gray}
</style>
<ul><li class="custom">one</li></ul>
<p class="custom">text</p>
<input placeholder="x"><textarea placeholder="y"></textarea>
<div style="overflow:auto;display:-webkit-box">box</div>`;

test(`${engine.name} every computed style lists the same standard properties in the same order`, async () => {
  const browser = await engine.launch();
  try {
    const page = await browser.newPage();
    await page.setContent(html);
    const lists = await page.evaluate(() => {
      const standard = (style) => [...style].filter((name) => !name.startsWith("--")).join(",");
      const pseudos = [null, "::before", "::after", "::marker", "::placeholder", "::selection"];
      return [...document.querySelectorAll("*")].flatMap((element) => pseudos.map((pseudo) => standard(getComputedStyle(element, pseudo))));
    });
    assert.ok(lists.length > 0);
    assert.ok(lists[0].length > 0);
    assert.deepEqual([...new Set(lists)].length, 1);
    await page.close();
  } finally {
    await browser.close();
  }
});
