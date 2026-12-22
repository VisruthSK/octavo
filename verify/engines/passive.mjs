import { canonicalStyle } from "../styles.mjs";

const STATES = ["hover", "active"];
const LIMIT = 100;

const COLLECT = (interactive, limit) => {
  const seen = new Set();
  const targets = [];
  for (const element of document.body?.querySelectorAll("*") ?? []) {
    if (targets.length === limit) break;
    if (element.namespaceURI !== "http://www.w3.org/1999/xhtml" || element.matches(interactive)) continue;
    const kind = `${element.localName}#${element.id}.${element.getAttribute("class") ?? ""}`;
    if (seen.has(kind) || element.getClientRects().length === 0) continue;
    seen.add(kind);
    targets.push(element);
  }
  const read = () => {
    for (const animation of document.getAnimations()) if (animation instanceof CSSTransition) animation.finish();
    return targets.map((element) => {
      const style = getComputedStyle(element);
      return new Map(Array.from(style, (property) => [property, style.getPropertyValue(property).replace(/url\([^)]*\)/g, "url()")]));
    });
  };
  let resting = read();
  let forced;
  window[Symbol.for("octavo.passive")] = {
    readForced: () => {
      forced = read();
    },
    changes: () => {
      const before = resting;
      resting = read();
      return forced.map((style, index) =>
        [...style]
          .filter(([property, value]) => before[index].get(property) !== value && resting[index].get(property) !== value)
          .map(([property, value]) => `${property}:${value}`)
          .join(";"));
    },
  };
  return targets;
};

export async function passiveStates(page, session, interactive) {
  const { result } = await session.send("Runtime.evaluate", { expression: `(${COLLECT})(${JSON.stringify(interactive)}, ${LIMIT})` });
  const { result: properties } = await session.send("Runtime.getProperties", { objectId: result.objectId, ownProperties: true });
  const elements = properties.filter(({ name }) => /^\d+$/.test(name));
  const nodes = await Promise.all(elements.map(({ value }) => session.send("DOM.requestNode", { objectId: value.objectId })));
  const force = (forcedPseudoClasses) => Promise.all(nodes.map(({ nodeId }) => session.send("CSS.forcePseudoState", { nodeId, forcedPseudoClasses })));
  const states = [];
  for (const state of STATES) {
    await force([state]);
    await page.evaluate(() => window[Symbol.for("octavo.passive")].readForced());
    await force([]);
    const changes = await page.evaluate(() => window[Symbol.for("octavo.passive")].changes());
    for (const [index, change] of changes.entries()) states.push([`:${state} on ${elements[index].value.description}`, canonicalStyle(change)]);
  }
  await page.evaluate(() => {
    delete window[Symbol.for("octavo.passive")];
  });
  await session.send("Runtime.releaseObject", { objectId: result.objectId });
  return states;
}
