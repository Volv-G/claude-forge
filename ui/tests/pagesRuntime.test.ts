import test from "node:test";
import assert from "node:assert/strict";
import { applyOps, getPath } from "../src/pages-runtime/patch.ts";
import { buildEmit, pageEventType, validEventType } from "../src/pages-runtime/validate.ts";
import { acceptHostMessage, blobName, CAPS_TIMEOUT_MS, filesOfDrop, filesOfPaste, fileIds, HostLink, NO_FORGE_REASON, NO_FORGE_SPEECH_REASON, NO_FORGE_STATE_REASON, OLD_FORGE_STATE_REASON, STATE_PATCH_TIMEOUT_MS, SPEECH_ANSWER_TIMEOUT_MS, REQUEST_TIMEOUT_MS, type LinkEnv } from "../src/pages-runtime/host.ts";
import { compilePage, loadPage } from "../src/pages-runtime/compile.ts";

const OLD_STATE = { enabled: false, reason: OLD_FORGE_STATE_REASON };

test("the test op compares by value, treats a missing path as null and keeps the patch atomic (same cases as Rust)", () => {
  let s: any = { d: { n: [1, 2], x: "a" } };
  s = applyOps(s, [{ op: "test", path: "d", value: { x: "a", n: [1.0, 2] } }, { op: "set", path: "d.x", value: "b" }]);
  assert.equal(s.d.x, "b");
  s = applyOps(s, [{ op: "test", path: "nope", value: null }, { op: "set", path: "k", value: 1 }]);
  const before = structuredClone(s);
  assert.throws(() => applyOps(s, [{ op: "set", path: "k", value: 2 }, { op: "test", path: "d.x", value: "zzz" }]), /value at `d.x` changed/);
  assert.deepEqual(s, before);
  assert.throws(() => applyOps(s, [{ op: "test", path: "d.x" }]), /needs a `value`/);
});

test("caps from an older host (no state, or a malformed one) disable saving only", async () => {
  const { env } = fakeEnv(true);
  const link = new HostLink(env);
  const caps = { ...tag, type: "caps", upload: CAPS, speech: { enabled: true, engine: "browser", armed: true } };
  link.onMessage(host(caps));
  assert.deepEqual(link.caps.state, OLD_STATE);
  assert.equal(link.caps.upload.enabled, true, "uploads stay as sent");
  assert.equal(link.caps.speech.enabled, true, "speech stays as sent");
  await assert.rejects(() => link.patchState([{ op: "set", path: "a", value: 1 }]), /newer Forge/);
  link.onMessage(host({ ...caps, state: { enabled: "yes" } }));
  assert.deepEqual(link.caps.state, OLD_STATE);
  assert.equal(link.caps.upload.enabled, true);
});

test("HostLink.patchState sends ops with the flush flag, resolves or rejects by request id and times out", async () => {
  const { env, sent, fire } = fakeEnv(true);
  const link = new HostLink(env);
  link.onMessage(host({ ...tag, type: "caps", upload: CAPS, state: { enabled: true } }));
  const ops = [{ op: "test", path: "d", value: null }, { op: "set", path: "d", value: { a: 1 } }];
  const ok = link.patchState(ops, true);
  const m = sent.at(-1).m;
  assert.deepEqual([m.type, m.flush, m.ops, sent.at(-1).origin], ["state.patch", true, ops, FORGE]);
  link.onMessage(host({ ...tag, type: "state.patched", req: m.req, ok: true }));
  await ok;
  const bad = link.patchState(ops);
  link.onMessage(host({ ...tag, type: "state.patched", req: sent.at(-1).m.req, ok: false, error: "op 0 (test at d): value at d changed" }));
  await assert.rejects(() => bad, /changed/);
  link.onMessage(host({ ...tag, type: "state.patched", req: "unknown", ok: true })); // ignored
  const late = link.patchState(ops);
  fire(STATE_PATCH_TIMEOUT_MS);
  await assert.rejects(() => late, /did not answer/);
  link.onMessage(host({ ...tag, type: "caps", upload: CAPS, state: { enabled: false, reason: NO_FORGE_STATE_REASON } }));
  await assert.rejects(() => link.patchState(ops), /Saving needs Forge/);
});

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
  assert.deepEqual(acceptHostMessage(host(caps), PARENT, FORGE), { type: "caps", upload: CAPS, speech: { enabled: false, reason: NO_FORGE_SPEECH_REASON, engine: "browser", armed: false }, state: OLD_STATE }, "a missing speech field disables speech only");
  const speech = { enabled: true, engine: "browser", armed: true };
  assert.deepEqual(acceptHostMessage(host({ ...caps, speech }), PARENT, FORGE), { type: "caps", upload: CAPS, speech, state: OLD_STATE });
  assert.equal((acceptHostMessage(host({ ...caps, speech: { enabled: true } }), PARENT, FORGE) as any).speech.enabled, false, "a malformed speech field too");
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
  assert.deepEqual([link.caps.upload.enabled, link.caps.upload.reason], [false, NO_FORGE_REASON]);
  assert.deepEqual([link.caps.speech.enabled, link.caps.speech.reason], [false, NO_FORGE_SPEECH_REASON]);
  assert.throws(() => link.speechStart({ mode: "hold", interim: true, maxMs: 1000 }, { onState() {}, onText() {}, onEnd() {} }), /Dictation needs Forge/);
  await assert.rejects(() => link.attach([{ blob: new Blob(["x"]), name: "a.txt" }]), /needs Forge/);
});

test("a parent that sends no caps within 3 s isn't Forge: uploads are disabled", () => {
  const { env, sent, fire } = fakeEnv(true);
  const link = new HostLink(env);
  assert.deepEqual(sent, [{ m: { ...tag, type: "hello" }, origin: FORGE }], "hello goes to the Forge origin only");
  assert.equal(link.caps.upload.enabled, false);
  let notified = 0;
  link.subscribe(() => notified++);
  fire(CAPS_TIMEOUT_MS);
  assert.deepEqual([link.caps.upload.enabled, link.caps.upload.reason, notified], [false, NO_FORGE_REASON, 1]);
});

test("caps from the host enable uploads; attach and remove are answered by request id", async () => {
  const { env, sent, fire } = fakeEnv(true);
  const link = new HostLink(env);
  link.onMessage(host({ ...tag, type: "caps", upload: CAPS }));
  assert.equal(link.caps.upload.enabled, true);
  fire(CAPS_TIMEOUT_MS); // the timer was cleared by the caps
  assert.equal(link.caps.upload.enabled, true);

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
  assert.deepEqual([link.caps.upload.enabled, link.caps.upload.reason], [false, "closed"]);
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

const SPEECH_ON = { enabled: true, engine: "browser", armed: false };
const speechListener = () => {
  const log: any[] = [];
  return { log, l: { onState: (s: string) => log.push(["state", s]), onText: (seq: number, final: boolean, text: string) => log.push(["text", seq, final, text]), onEnd: (r: string, e?: string) => log.push(["end", r, e]) } as any };
};

test("speech is gated on caps.speech while uploads stay gated on caps.upload", async () => {
  const { env, sent } = fakeEnv(true);
  const link = new HostLink(env);
  // Uploads on, speech off.
  link.onMessage(host({ ...tag, type: "caps", upload: CAPS, speech: { ...SPEECH_ON, enabled: false, reason: "Dictation isn't available in Firefox." } }));
  assert.throws(() => link.speechStart({ mode: "hold", interim: true, maxMs: 1000 }, speechListener().l), /Firefox/);
  const p = link.attach([{ blob: new Blob(["x"]), name: "a.txt" }]);
  assert.equal(sent.at(-1).m.type, "attach", "uploads still work");
  void p.catch(() => {});
  // Speech on, uploads off.
  link.onMessage(host({ ...tag, type: "caps", upload: { ...CAPS, enabled: false, reason: "closed" }, speech: SPEECH_ON }));
  await assert.rejects(() => link.attach([{ blob: new Blob(["x"]), name: "a.txt" }]), /closed/);
  const { l } = speechListener();
  const req = link.speechStart({ mode: "toggle", lang: "en-US", interim: true, maxMs: 5000 }, l);
  assert.deepEqual(sent.at(-1), { m: { ...tag, type: "speech.start", req, mode: "toggle", lang: "en-US", interim: true, max_ms: 5000 }, origin: FORGE });
});

test("a speech session gets many states and texts and one end, then later messages are dropped", () => {
  const { env, sent } = fakeEnv(true);
  const link = new HostLink(env);
  link.onMessage(host({ ...tag, type: "caps", upload: CAPS, speech: SPEECH_ON }));
  const { log, l } = speechListener();
  const req = link.speechStart({ mode: "hold", interim: true, maxMs: 60000 }, l);
  link.onMessage(host({ ...tag, type: "speech.state", req, state: "waiting" }));
  link.onMessage(host({ ...tag, type: "speech.state", req, state: "listening" }));
  link.onMessage(host({ ...tag, type: "speech.text", req, seq: 1, final: false, text: "hel" }));
  link.onMessage(host({ ...tag, type: "speech.text", req, seq: 2, final: true, text: "hello" }));
  link.onMessage(host({ ...tag, type: "speech.text", req: "other", seq: 1, final: true, text: "ignored" }), );
  link.onMessage(host({ ...tag, type: "speech.text", req, seq: 3, final: true, text: "forged" }, { origin: "https://evil.example" }));
  link.onMessage(host({ ...tag, type: "speech.end", req, reason: "released" }));
  link.onMessage(host({ ...tag, type: "speech.end", req, reason: "user" }));
  link.onMessage(host({ ...tag, type: "speech.text", req, seq: 4, final: true, text: "late" }));
  assert.deepEqual(log, [["state", "waiting"], ["state", "listening"], ["text", 1, false, "hel"], ["text", 2, true, "hello"], ["end", "released", undefined]]);
  link.speechStop(req);
  assert.equal(sent.at(-1).m.type, "speech.start", "no stop for a finished session");
  // Bad shapes are ignored.
  assert.equal(acceptHostMessage(host({ ...tag, type: "speech.end", req, reason: "boom" }), PARENT, FORGE), null);
  assert.equal(acceptHostMessage(host({ ...tag, type: "speech.state", req, state: "x" }), PARENT, FORGE), null);
  assert.equal(acceptHostMessage(host({ ...tag, type: "speech.text", req, seq: "1", final: true, text: "a" }), PARENT, FORGE), null);
});

test("no speech.state within 3 s ends the session with an error", () => {
  const { env, sent, fire } = fakeEnv(true);
  const link = new HostLink(env);
  link.onMessage(host({ ...tag, type: "caps", upload: CAPS, speech: SPEECH_ON }));
  const { log, l } = speechListener();
  const req = link.speechStart({ mode: "hold", interim: true, maxMs: 1000 }, l);
  fire(SPEECH_ANSWER_TIMEOUT_MS);
  assert.deepEqual(log, [["end", "error", "Forge did not answer"]]);
  assert.deepEqual(sent.at(-1).m, { ...tag, type: "speech.stop", req });
  // An answered session has no such timeout.
  const b = speechListener();
  const req2 = link.speechStart({ mode: "hold", interim: true, maxMs: 1000 }, b.l);
  link.onMessage(host({ ...tag, type: "speech.state", req: req2, state: "waiting" }));
  fire(SPEECH_ANSWER_TIMEOUT_MS);
  assert.deepEqual(b.log, [["state", "waiting"]]);
});

test("engine local and the transcribing state are accepted, unknown values are not", () => {
  const caps = { ...tag, type: "caps", upload: CAPS };
  const local = { enabled: true, engine: "local", armed: true };
  assert.deepEqual(acceptHostMessage(host({ ...caps, speech: local }), PARENT, FORGE), { type: "caps", upload: CAPS, speech: local, state: OLD_STATE });
  assert.equal((acceptHostMessage(host({ ...caps, speech: { ...local, engine: "cloud" } }), PARENT, FORGE) as any).speech.enabled, false, "an unknown engine disables speech only");
  assert.deepEqual(acceptHostMessage(host({ ...tag, type: "speech.state", req: "r1", state: "transcribing" }), PARENT, FORGE), { type: "speech.state", req: "r1", state: "transcribing" });
  assert.equal(acceptHostMessage(host({ ...tag, type: "speech.state", req: "r1", state: "thinking" }), PARENT, FORGE), null);
});
