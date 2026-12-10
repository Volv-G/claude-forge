import test from "node:test";
import assert from "node:assert/strict";
import { applyOps, getPath } from "../src/pages-runtime/patch.ts";
import { buildEmit, pageEventType, validEventType } from "../src/pages-runtime/validate.ts";
import { acceptHostMessage, blobName, CAPS_TIMEOUT_MS, filesOfDrop, filesOfPaste, fileIds, HostLink, NO_FORGE_REASON, REQUEST_TIMEOUT_MS, type LinkEnv } from "../src/pages-runtime/host.ts";
import { compilePage, loadPage } from "../src/pages-runtime/compile.ts";

test("set / append / merge / remove (same cases as the Rust tests)", () => {
  let s: any = applyOps({}, [
    { op: "set", path: "answers.q1", value: "hi" },
    { op: "append", path: "items", value: "a" },
    { op: "append", path: "items", value: "b" },
  ]);
  assert.deepEqual(s, { answers: { q1: "hi" }, items: ["a", "b"] });
  s = applyOps(s, [
    { op: "merge", path: "answers", value: { q2: "yo", n: { x: 1 } } },
    { op: "merge", path: "answers", value: { n: { y: 2 } } },
  ]);
  assert.deepEqual(s.answers, { q1: "hi", q2: "yo", n: { x: 1, y: 2 } });
  s = applyOps(s, [{ op: "remove", path: "items.0" }, { op: "remove", path: "answers.q1" }, { op: "remove", path: "nope.x" }]);
  assert.deepEqual(s, { answers: { q2: "yo", n: { x: 1, y: 2 } }, items: ["b"] });
  s = applyOps(s, [{ op: "set", path: "items.1", value: "c" }, { op: "set", path: "items.0", value: "z" }]);
  assert.deepEqual(s.items, ["z", "c"]);
  assert.deepEqual(applyOps(s, [{ op: "set", path: "", value: { fresh: true } }]), { fresh: true });
});

test("ops are atomic and validated; input is not mutated", () => {
  const s = { a: 1 };
  assert.throws(() => applyOps(s, [{ op: "set", path: "b", value: 2 }, { op: "append", path: "a", value: 3 }]), /not an array/);
  assert.deepEqual(s, { a: 1 });
  assert.throws(() => applyOps(s, [{ op: "bogus", path: "a" }]));
  assert.throws(() => applyOps(s, [{ op: "set", path: "a" }]), /needs a `value`/);
  assert.throws(() => applyOps(s, [{ op: "set", path: "__proto__.x", value: 1 }]));
  assert.throws(() => applyOps(s, [{ op: "set", path: "", value: 5 }]));
  assert.throws(() => applyOps(s, [{ op: "merge", path: "a", value: { x: 1 } }]));
  assert.equal(({} as any).x, undefined);
});

test("getPath reads nested values", () => {
  const s = { a: { b: [10, { c: 3 }] } };
  assert.equal(getPath(s, "a.b.1.c"), 3);
  assert.equal(getPath(s, ""), s);
  assert.equal(getPath(s, "a.x"), undefined);
  assert.equal(getPath(s, "a.b.9"), undefined);
});

test("event types are prefixed and validated", () => {
  assert.equal(pageEventType("click"), "page.click");
  assert.equal(pageEventType("page.submit"), "page.submit");
  assert.throws(() => pageEventType("Bad Type"));
  assert.ok(validEventType("a.b"));
  assert.ok(!validEventType("nodots"));
  assert.ok(!validEventType("a.".repeat(40) + "b"));
});

test("emit enforces allowed targets and the data limit", () => {
  const allowed = ["prime", "worker:coder"];
  assert.deepEqual(buildEmit("go", { a: 1 }, undefined, allowed), { type: "page.go", data: { a: 1 } });
  assert.deepEqual(buildEmit("go", undefined, { targets: ["prime"] }, allowed), { type: "page.go", data: null, targets: ["prime"] });
  assert.throws(() => buildEmit("go", 1, { targets: ["worker:other"] }, allowed), /not allowed/);
  assert.throws(() => buildEmit("go", "x".repeat(17 * 1024), undefined, allowed), /too large/);
});

test("pages compile and may only import react and forge", () => {
  const forge = { emit: () => "emitted" };
  const React = { createElement: (t: unknown, p: unknown, ...c: unknown[]) => ({ t, p, c }) };
  const src = `import { emit } from "forge";\nimport * as R from "react";\ntype P = { n: number };\nexport default function Page(): any { const p: P = { n: 1 }; return <b id="x">{emit() + p.n}</b>; }`;
  const Page = loadPage(compilePage(src), { react: React, forge }, React) as () => any;
  const el = Page();
  assert.equal(el.t, "b");
  assert.deepEqual(el.c, ["emitted1"]);
  assert.throws(() => loadPage(compilePage(`import fs from "fs"; export default function Page(){ return fs; }`), { react: React, forge }, React), /only import/);
  assert.throws(() => loadPage(compilePage(`export const x = 1;`), { react: React, forge }, React), /export default/);
  assert.throws(() => compilePage(`export default function Page( {`));
});

// ---- file uploads: the page's side of the host protocol --------------------------------

const ID1 = "3f2b8c1e-9a4d-4e6f-8b7a-1c2d3e4f5a6b";
const ID2 = "4a2b8c1e-9a4d-4e6f-8b7a-1c2d3e4f5a6c";
const FORGE = "https://forge.example";
const PARENT = { name: "parent" };
const CAPS = { enabled: true, max_file_bytes: 1000, max_files_per_message: 10, max_message_bytes: 5000, remaining_files: 5, remaining_bytes: 4000 };
const host = (data: unknown, over: Partial<{ source: unknown; origin: string }> = {}) => ({ source: PARENT, origin: FORGE, data, ...over });
const tag = { forge: "page-host", v: 1 };

test("emit carries file ids (objects become ids) and validates them", () => {
  const allowed = ["prime"];
  assert.deepEqual(buildEmit("go", { a: 1 }, { files: [ID1, { id: ID2 }] }, allowed), { type: "page.go", data: { a: 1 }, files: [ID1, ID2] });
  assert.deepEqual(buildEmit("go", null, { files: [] }, allowed), { type: "page.go", data: null }, "no files: no field");
  assert.deepEqual(buildEmit("go", null, { targets: ["prime"], files: [ID1] }, allowed), { type: "page.go", data: null, targets: ["prime"], files: [ID1] });
  assert.throws(() => buildEmit("go", null, { files: ["../x"] }, allowed), /not a file id/);
  assert.throws(() => buildEmit("go", null, { files: [ID1, ID1] }, allowed), /twice/);
  assert.throws(() => buildEmit("go", null, { files: Array.from({ length: 11 }, (_, i) => `4a2b8c1e-9a4d-4e6f-8b7a-1c2d3e4f5a${String(i).padStart(2, "0")}`) }, allowed), /at most 10/);
  assert.deepEqual(fileIds(undefined), []);
});

test("the page accepts host messages only from its parent and the Forge origin", () => {
  const caps = { ...tag, type: "caps", upload: CAPS };
  assert.deepEqual(acceptHostMessage(host(caps), PARENT, FORGE), { type: "caps", upload: CAPS });
  assert.equal(acceptHostMessage(host(caps, { source: {} }), PARENT, FORGE), null, "not the parent");
  assert.equal(acceptHostMessage(host(caps, { origin: "https://evil.example" }), PARENT, FORGE), null, "another origin");
  assert.equal(acceptHostMessage(host(caps, { origin: "null" }), PARENT, FORGE), null);
  assert.equal(acceptHostMessage(host(caps), null, FORGE), null, "top-level page has no parent");
  assert.equal(acceptHostMessage(host({ ...caps, v: 2 }), PARENT, FORGE), null);
  assert.equal(acceptHostMessage(host({ ...caps, forge: "x" }), PARENT, FORGE), null);
  assert.equal(acceptHostMessage(host({ ...tag, type: "caps", upload: { ...CAPS, remaining_files: "5" } }), PARENT, FORGE), null);
  assert.equal(acceptHostMessage(host({ ...tag, type: "caps", upload: { ...CAPS, enabled: "yes" } }), PARENT, FORGE), null);
  const file = { id: ID1, name: "a.png", size: 3, media_type: "image/png", kind: "image", thumb: "data:image/jpeg;base64,AA==" };
  const attached = { ...tag, type: "attached", req: "r1", results: [{ ok: true, file }, { ok: false, name: "b", error: "no" }] };
  assert.deepEqual(acceptHostMessage(host(attached), PARENT, FORGE), attached && { type: "attached", req: "r1", results: attached.results });
  assert.equal(acceptHostMessage(host({ ...attached, results: [{ ok: true, file: { ...file, id: "../x" } }] }), PARENT, FORGE), null, "a bad id");
  const bad = acceptHostMessage(host({ ...attached, results: [{ ok: true, file: { ...file, thumb: "javascript:alert(1)" } }] }), PARENT, FORGE);
  assert.equal((bad as any).results[0].file.thumb, undefined, "only data:image thumbnails pass");
  assert.deepEqual(acceptHostMessage(host({ ...tag, type: "removed", req: "r2", ok: false, error: "sent" }), PARENT, FORGE), { type: "removed", req: "r2", ok: false, error: "sent" });
  assert.equal(acceptHostMessage(host({ ...tag, type: "removed", req: "r2" }), PARENT, FORGE), null);
});

function fakeEnv(parent: boolean) {
  const sent: any[] = [];
  const timers: { fn: () => void; ms: number; live: boolean }[] = [];
  let n = 0;
  const env: LinkEnv = {
    parent: parent ? Object.assign(PARENT, { postMessage: (m: unknown, origin: string) => void sent.push({ m, origin }) }) : null,
    forgeOrigin: FORGE,
    setTimeout: (fn, ms) => timers.push({ fn, ms, live: true }) - 1,
    clearTimeout: (t) => void (timers[t as number].live = false),
    newReq: () => `req${++n}`,
  };
  const fire = (ms: number) => timers.filter((t) => t.live && t.ms === ms).forEach((t) => ((t.live = false), t.fn()));
  return { env, sent, fire };
}

test("a page without a Forge parent has uploads disabled with the reason", async () => {
  const { env } = fakeEnv(false);
  const link = new HostLink(env);
  assert.deepEqual([link.caps.enabled, link.caps.reason], [false, NO_FORGE_REASON]);
  await assert.rejects(() => link.attach([{ blob: new Blob(["x"]), name: "a.txt" }]), /needs Forge/);
});

test("a parent that sends no caps within 3 s isn't Forge: uploads are disabled", () => {
  const { env, sent, fire } = fakeEnv(true);
  const link = new HostLink(env);
  assert.deepEqual(sent, [{ m: { ...tag, type: "hello" }, origin: FORGE }], "hello goes to the Forge origin only");
  assert.equal(link.caps.enabled, false);
  let notified = 0;
  link.subscribe(() => notified++);
  fire(CAPS_TIMEOUT_MS);
  assert.deepEqual([link.caps.enabled, link.caps.reason, notified], [false, NO_FORGE_REASON, 1]);
});

test("caps from the host enable uploads; attach and remove are answered by request id", async () => {
  const { env, sent, fire } = fakeEnv(true);
  const link = new HostLink(env);
  link.onMessage(host({ ...tag, type: "caps", upload: CAPS }));
  assert.equal(link.caps.enabled, true);
  fire(CAPS_TIMEOUT_MS); // the timer was cleared by the caps
  assert.equal(link.caps.enabled, true);

  const blob = new Blob(["hello"]);
  const p = link.attach([{ blob, name: "a.txt" }]);
  const req = sent[1].m;
  assert.deepEqual([req.type, req.req, req.files[0].name, req.files[0].blob === blob, sent[1].origin], ["attach", "req1", "a.txt", true, FORGE]);
  // A forged answer (wrong source or origin) changes nothing; the right one resolves.
  link.onMessage(host({ ...tag, type: "attached", req: "req1", results: [{ ok: false, name: "a.txt", error: "forged" }] }, { origin: "https://evil.example" }));
  link.onMessage(host({ ...tag, type: "attached", req: "req9", results: [] }));
  const file = { id: ID1, name: "a.txt", size: 5, media_type: "text/plain", kind: "text" };
  link.onMessage(host({ ...tag, type: "attached", req: "req1", results: [{ ok: true, file }] }));
  assert.deepEqual(await p, [{ ok: true, file }]);

  const r = link.remove(ID1);
  link.onMessage(host({ ...tag, type: "removed", req: "req2", ok: false, error: "already delivered" }));
  await assert.rejects(() => r, /already delivered/);
  const r2 = link.remove(ID1);
  link.onMessage(host({ ...tag, type: "removed", req: "req3", ok: true }));
  await r2;
  // New caps replace the old.
  link.onMessage(host({ ...tag, type: "caps", upload: { ...CAPS, enabled: false, reason: "closed" } }));
  assert.deepEqual([link.caps.enabled, link.caps.reason], [false, "closed"]);
  await assert.rejects(() => link.remove(ID1), /closed/);
});

test("a request the host never answers fails after 120 s", async () => {
  const { env, fire } = fakeEnv(true);
  const link = new HostLink(env);
  link.onMessage(host({ ...tag, type: "caps", upload: CAPS }));
  const p = link.attach([{ blob: new Blob(["x"]), name: "a.txt" }]);
  fire(REQUEST_TIMEOUT_MS);
  await assert.rejects(() => p, /did not answer/);
});

test("paste and drop extraction reuses the chat helpers", () => {
  const png = { type: "image/png", name: "image.png" } as File;
  const pdf = { type: "application/pdf", name: "cv.pdf" } as File;
  const items = [png, pdf].map((f) => ({ kind: "file", type: f.type, getAsFile: () => f }));
  assert.deepEqual(filesOfPaste({ items, getData: () => "" }), [png, pdf]);
  assert.deepEqual(filesOfPaste({ items, getData: () => "some text" }), [pdf], "images are left out when the clipboard has text too");
  assert.deepEqual(filesOfPaste({ items: [], getData: () => "" }), []);
  assert.deepEqual(filesOfDrop({ files: [png, pdf] }), [png, pdf]);
});

test("blobs without a name get one from their type", () => {
  assert.equal(blobName(Object.assign(new Blob(["x"]), { name: "cv.pdf" })), "cv.pdf");
  assert.equal(blobName(new Blob(["x"], { type: "image/png" })), "image.png");
  assert.equal(blobName(new Blob(["x"], { type: "image/jpeg" }), 1), "image-2.jpg");
  assert.equal(blobName(new Blob(["x"], { type: "text/plain" })), "file.txt");
  assert.equal(blobName(new Blob(["x"])), "file.bin");
});
