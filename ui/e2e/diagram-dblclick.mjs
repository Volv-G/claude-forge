// Browser regression test: double-click on a group's caption bar renames the group (no node is added); double-click
// on empty canvas adds a node; the rename pencil works. Needs a real browser, so it is NOT part of `npm test`.
//   npm i --no-save playwright-core   (once; no browser download)
//   npm run e2e:diagram               (uses the installed Edge, channel "msedge"; E2E_CHANNEL=chrome for Chrome)
import { build } from "vite";
import http from "node:http";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "..");
let chromium;
try {
  ({ chromium } = await import("playwright-core"));
} catch {
  console.error("playwright-core is missing: run `npm i --no-save playwright-core` in ui/ first.");
  process.exit(2);
}

const out = fs.mkdtempSync(path.join(os.homedir(), "forge-e2e-diagram-"));
await build({
  root,
  logLevel: "warn",
  configFile: false,
  define: { "process.env.NODE_ENV": JSON.stringify("production") },
  build: { outDir: out, emptyOutDir: true, lib: { entry: path.join(here, "diagram-entry.ts"), name: "E2E", formats: ["iife"], fileName: () => "entry.js" } },
});
const js = fs.readFileSync(path.join(out, "entry.js"));
const html = `<!doctype html><html><body style="margin:0"><div id="root" style="width:900px"></div><script src="/entry.js"></script></body></html>`;
const server = http.createServer((req, res) => {
  if (req.url?.startsWith("/entry.js")) res.writeHead(200, { "content-type": "text/javascript" }).end(js);
  else res.writeHead(200, { "content-type": "text/html" }).end(html);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const port = server.address().port;

let failed = 0;
const check = (ok, what, extra = "") => {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}${ok ? "" : " " + extra}`);
  if (!ok) failed++;
};
const browser = await chromium.launch({ channel: process.env.E2E_CHANNEL || "msedge", headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 900, height: 600 } });
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  await page.goto(`http://127.0.0.1:${port}/`);
  await page.waitForSelector("svg.forge-diagram-canvas [data-hit^='group|']");
  const nodes = () => page.locator("svg.forge-diagram-canvas g[data-node]").count();
  const editor = () => page.locator("textarea.forge-diagram-editor");
  const caption = async () => {
    const b = await page.locator("svg.forge-diagram-canvas rect[data-hit='group|g1']").boundingBox();
    return { x: b.x + 30, y: b.y + b.height / 2, box: b };
  };

  const c = await caption();
  const under = await page.evaluate(([x, y]) => document.elementFromPoint(x, y)?.closest("[data-hit]")?.getAttribute("data-hit") ?? null, [c.x, c.y]);
  check(under === "group|g1", "element under the caption bar is the group header", `(got ${under})`);

  const before = await nodes();
  await page.mouse.move(c.x, c.y);
  await page.mouse.dblclick(c.x, c.y);
  await page.waitForTimeout(200);
  check((await editor().count()) === 1 && /group/i.test((await editor().getAttribute("aria-label")) ?? ""), "double-click on the caption opens the group rename editor");
  check((await nodes()) === before, "double-click on the caption adds no node", `(${before} -> ${await nodes()})`);
  await page.keyboard.press("Escape");
  await page.waitForTimeout(100);

  // The pencil button: reachable by keyboard, opens the editor.
  const pencil = page.getByRole("button", { name: /rename group/i });
  check((await pencil.count()) === 1, "the group header has a rename button with an aria-label");
  await pencil.focus();
  await page.keyboard.press("Enter");
  await page.waitForTimeout(200);
  check((await editor().count()) === 1, "Enter on the focused rename button opens the editor");
  await page.keyboard.press("Escape");
  await page.waitForTimeout(100);
  await pencil.click();
  await page.waitForTimeout(200);
  check((await editor().count()) === 1 && (await nodes()) === before, "clicking the rename button opens the editor, no node added");
  await page.keyboard.press("Escape");
  await page.waitForTimeout(100);

  // Empty canvas: adds a node.
  const svg = await page.locator("svg.forge-diagram-canvas").boundingBox();
  const ex = svg.x + svg.width - 40;
  const ey = svg.y + svg.height - 40;
  await page.mouse.dblclick(ex, ey);
  await page.waitForTimeout(200);
  check((await nodes()) === before + 1, "double-click on empty canvas adds a node", `(${before} -> ${await nodes()})`);
  check(errors.length === 0, "no page errors", errors.join("; "));

  // Scenario 2: the realistic page (toolbar, default fit, content above, 4 nodes / 3 edges / a group of 2).
  await page.goto(`http://127.0.0.1:${port}/?realistic`);
  await page.waitForSelector("svg.forge-diagram-canvas [data-hit^='group|']");
  const n0 = await nodes();
  check(n0 === 4, "realistic: 4 nodes", `(${n0})`);
  // Measured fresh each time: the page may scroll (the editor autofocuses) between two gestures.
  const spotOf = async (name) => {
    const hdr = await page.locator("svg.forge-diagram-canvas rect[data-hit='group|g1']").boundingBox();
    const txt = await page.locator("svg.forge-diagram-canvas text", { hasText: /Backend|Services/ }).first().boundingBox();
    if (name === "caption text") return [txt.x + txt.width / 2, txt.y + txt.height / 2];
    if (name === "header bar right of the text") return [hdr.x + hdr.width - 60, hdr.y + hdr.height / 2];
    return [hdr.x + 30, hdr.y + hdr.height / 2];
  };
  const spots = ["caption text", "header bar right of the text", "header bar x+30"];
  for (const name of spots) {
    const [x, y] = await spotOf(name);
    const hit = await page.evaluate(([x, y]) => document.elementFromPoint(x, y)?.closest("[data-hit]")?.getAttribute("data-hit") ?? null, [x, y]);
    await page.mouse.move(x, y);
    await page.mouse.dblclick(x, y);
    await page.waitForTimeout(250);
    check((await editor().count()) === 1, `realistic: double-click on ${name} opens the editor`, `(hit ${hit})`);
    check((await nodes()) === n0, `realistic: double-click on ${name} adds no node`, `(hit ${hit}; ${n0} -> ${await nodes()})`);
    await page.keyboard.press("Escape");
    await page.waitForTimeout(100);
  }
  // Rename by typing.
  { const [x, y] = await spotOf("caption text"); await page.mouse.dblclick(x, y); }
  await page.waitForTimeout(200);
  await page.keyboard.press("Control+A");
  await page.keyboard.type("Services");
  await page.keyboard.press("Enter");
  await page.waitForTimeout(200);
  check((await page.locator("svg.forge-diagram-canvas text", { hasText: "Services" }).count()) >= 1, "realistic: typing a new name + Enter renames the group");
  check((await nodes()) === n0, "realistic: renaming added no node", `(${n0} -> ${await nodes()})`);
  // Empty canvas adds exactly one node.
  const sv = await page.locator("svg.forge-diagram-canvas").boundingBox();
  await page.mouse.dblclick(sv.x + sv.width - 40, sv.y + sv.height - 40);
  await page.waitForTimeout(250);
  check((await nodes()) === n0 + 1, "realistic: double-click on empty canvas adds exactly one node", `(${n0} -> ${await nodes()})`);
  await page.keyboard.press("Escape");

  // Read-only: no rename button, double-click renames nothing.
  await page.goto(`http://127.0.0.1:${port}/?readonly`);
  await page.waitForSelector("svg.forge-diagram-canvas [data-hit^='group|']");
  check((await page.getByRole("button", { name: /rename group/i }).count()) === 0, "read-only: no rename button");
  const c2 = await caption();
  await page.mouse.dblclick(c2.x, c2.y);
  await page.waitForTimeout(200);
  check((await editor().count()) === 0 && (await nodes()) === before, "read-only: double-click on the caption does nothing");
} finally {
  await browser.close();
  server.close();
  fs.rmSync(out, { recursive: true, force: true });
}
console.log(failed ? `${failed} check(s) FAILED` : "all checks passed");
process.exit(failed ? 1 : 0);
