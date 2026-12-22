import assert from "node:assert/strict";
import { after, test } from "node:test";
import { launch } from "./chromium.mjs";
import { passiveStates } from "./passive.mjs";

const browser = await launch();
after(() => browser.close());

test("only what a forced state changes is reported, not what the page changes meanwhile", async () => {
  const page = await browser.newPage();
  await page.setContent("<style>p:hover{color:red} p:active{color:blue} .hidden{opacity:0}</style><p>text</p>");
  const session = await page.context().newCDPSession(page);
  await session.send("DOM.enable");
  await session.send("CSS.enable");
  await session.send("DOM.getDocument", { depth: 0 });
  const hidingWhileActive = {
    send: async (method, parameters) => {
      if (parameters?.forcedPseudoClasses?.includes("active")) await page.evaluate(() => document.querySelector("p").classList.add("hidden"));
      return session.send(method, parameters);
    },
  };
  const states = new Map(await passiveStates(page, hidingWhileActive, "a"));
  await page.close();
  assert.match(states.get(":hover on p"), /color:/);
  assert.match(states.get(":active on p"), /color:/);
  assert.doesNotMatch(states.get(":active on p"), /opacity/);
});
