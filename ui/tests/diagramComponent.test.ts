import test from "node:test";
import assert from "node:assert/strict";
import { DiagramController, REFETCH_AFTER_MS, READ_ONLY_MESSAGE } from "../src/pages-runtime/diagram/controller.ts";
import * as E from "../src/pages-runtime/diagram/edit.ts";
import type { DiagramDoc } from "../src/pages-runtime/diagram/format.ts";
import { jsonEq } from "../src/pages-runtime/patch.ts";

const raw = (over: object = {}): any => ({
  format: "forge.diagram",
  version: 1,
  nodes: [
    { id: "a", kind: "service", label: "A", x: 100, y: 100 },
    { id: "b", kind: "service", label: "B", x: 400, y: 100 },
  ],
  edges: [{ id: "e1", from: "a", to: "b" }],
  groups: [],
  ...over,
});
const tick = () => new Promise<void>((r) => setImmediate(r));

function rig(initial: unknown = raw(), opts: { caps?: { enabled: boolean; reason?: string }; readOnly?: boolean } = {}) {
  const sent: { ops: any[]; flush: boolean }[] = [];
  const waiting: { ok(): void; fail(m: string): void }[] = [];
  let now = 0;
  const timers: { fn: () => void; at: number; live: boolean }[] = [];
  const caps = opts.caps ?? { enabled: true };
  let refetched = 0;
  let refetchValue: unknown = initial;
  const ctl = new DiagramController({
    initial,
    path: "diagram",
    ...(opts.readOnly ? { readOnly: true } : {}),
    send: (ops, flush) => {
      sent.push({ ops, flush });
      return new Promise<void>((res, rej) => waiting.push({ ok: () => res(), fail: (m) => rej(new Error(m)) }));
    },
    caps: () => caps,
    refetch: () => {
      refetched++;
      return Promise.resolve(refetchValue);
    },
    timers: { set: (fn, ms) => timers.push({ fn, at: now + ms, live: true }) - 1, clear: (h) => void (timers[h as number].live = false), now: () => now },
  });
  const advance = async (ms: number) => {
    const end = now + ms;
    for (;;) {
      const next = timers.filter((t) => t.live && t.at <= end).sort((p, q) => p.at - q.at)[0];
      if (!next) break;
      next.live = false;
      now = Math.max(now, next.at);
      next.fn();
      await tick();
    }
    now = end;
  };
  return { ctl, sent, waiting, advance, caps, refetched: () => refetched, setRefetch: (v: unknown) => (refetchValue = v) };
}
const label = (d: DiagramDoc, id: string) => d.nodes.find((n) => n.id === id)?.label;
const edit = (ctl: DiagramController, text: string, id = "a", now = false) => ctl.commit((E.setLabel(ctl.doc, { type: "node", id }, text) as { doc: DiagramDoc }).doc, now);
const REFUSED = "op 0 (`test` at `diagram`): value at `diagram` changed";

test("loading never writes, and a document without positions is laid out only in memory", async () => {
  const r = rig({ format: "forge.diagram", version: 1, nodes: [{ id: "a" }, { id: "b" }], edges: [{ id: "e1", from: "a", to: "b" }] });
  assert.ok(r.ctl.doc.nodes.every((n) => typeof n.x === "number"));
  await r.advance(60_000);
  assert.deepEqual(r.sent, []);
  assert.equal(r.ctl.getSnapshot().status, "saved");
});

test("renaming a group commits one undoable step; read-only refuses", async () => {
  const r = rig(raw({ groups: [{ id: "g1", label: "G", members: ["a"] }] }));
  const rename = (text: string) => ctlRename(r.ctl, text);
  assert.equal(rename("Core"), true);
  assert.equal(r.ctl.doc.groups[0].label, "Core");
  assert.equal(r.ctl.undo(), true);
  assert.equal(r.ctl.doc.groups[0].label, "G");
  assert.equal(r.ctl.redo(), true);
  assert.equal(r.ctl.doc.groups[0].label, "Core");
  const ro = rig(raw({ groups: [{ id: "g1", label: "G", members: ["a"] }] }), { readOnly: true });
  assert.equal(ctlRename(ro.ctl, "X"), false);
  assert.equal(ro.ctl.doc.groups[0].label, "G");
});
function ctlRename(ctl: DiagramController, text: string): boolean {
  return ctl.commit((E.setLabel(ctl.doc, { type: "group", id: "g1" }, text) as { doc: DiagramDoc }).doc);
}

test("edge and node renames are one undoable step each", () => {
  const r = rig();
  r.ctl.commit((E.setLabel(r.ctl.doc, { type: "edge", id: "e1" }, "HTTPS") as { doc: DiagramDoc }).doc);
  assert.equal(r.ctl.doc.edges[0].label, "HTTPS");
  r.ctl.undo();
  assert.equal(r.ctl.doc.edges[0].label, undefined);
  edit(r.ctl, "Z");
  r.ctl.undo();
  assert.equal(label(r.ctl.doc, "a"), "A");
});

test("first save with no stored value sends test with an explicit null value", async () => {
  for (const initial of [null, undefined]) {
    const r = rig(initial === undefined ? { ...raw(), x: 0 } : initial);
    if (initial === undefined) r.ctl.setServer(undefined);
    r.ctl.commit((E.addNode(r.ctl.doc, "service") as { doc: DiagramDoc }).doc);
    await r.advance(600);
    assert.equal(r.sent.length, 1);
    const t = r.sent[0].ops[0];
    assert.deepEqual([t.op, t.path, "value" in t, t.value], ["test", "diagram", true, null]);
    // It survives JSON, as in the host message.
    assert.equal(JSON.parse(JSON.stringify(r.sent[0].ops))[0].value, null);
  }
});

test("a save after the state was cleared externally tests against null", async () => {
  const r = rig();
  edit(r.ctl, "A1");
  r.ctl.setServer(undefined);
  await r.advance(5000);
  assert.ok(r.sent.length >= 1);
  const ops = r.sent.at(-1)!.ops;
  assert.ok("value" in ops[0] && ops[0].value === null, JSON.stringify(ops[0]));
});

test("a rejected save names its source and is reported", async () => {
  const reports: string[] = [];
  const sent: Promise<void>[] = [];
  const ctl = new DiagramController({
    initial: raw(),
    path: "diagram",
    source: '<Diagram path="diagram">',
    report: (m) => reports.push(m),
    send: () => {
      const p = Promise.reject(new Error("op 0 (`test` at `diagram`): `test` needs a `value`"));
      sent.push(p);
      return p;
    },
    timers: { set: (fn) => (setImmediate(fn), 0), clear: () => {}, now: () => 0 },
  });
  edit(ctl, "A1", "a", true);
  await new Promise((res) => setTimeout(res, 20));
  const reason = ctl.getSnapshot().reason ?? "";
  assert.match(reason, /^diagram save from <Diagram path="diagram">: op 0/);
  assert.equal(reports.length, 1);
  assert.equal(reports[0], reason);
});

test("a legacy short-key value is converted on load and not written back", async () => {
  const r = rig({ v: 1, n: [{ i: "a", t: "A", s: "svc" }], e: [] });
  assert.equal(label(r.ctl.doc, "a"), "A");
  await r.advance(10_000);
  assert.deepEqual(r.sent, []);
});

test("a save is debounced and sends [test(server), set(local)]; only one is in flight", async () => {
  const r = rig();
  edit(r.ctl, "A1");
  assert.equal(r.ctl.getSnapshot().status, "unsaved");
  await r.advance(599);
  assert.equal(r.sent.length, 0);
  await r.advance(1);
  assert.equal(r.sent.length, 1);
  assert.deepEqual(r.sent[0].ops.map((o) => [o.op, o.path]), [["test", "diagram"], ["set", "diagram"]]);
  assert.deepEqual(r.sent[0].ops[0].value, raw());
  assert.equal(label(r.sent[0].ops[1].value, "a"), "A1");
  assert.equal(r.sent[0].flush, false);
  assert.equal(r.ctl.getSnapshot().status, "saving");
  edit(r.ctl, "A2");
  await r.advance(5000);
  assert.equal(r.sent.length, 1, "no second save while one is in flight");
});

test("an edit during an in-flight save is kept: ok confirms, the next save tests against the sent doc", async () => {
  const r = rig();
  edit(r.ctl, "A1", "a", true);
  await r.advance(0);
  const first = r.sent[0].ops[1].value;
  edit(r.ctl, "A2");
  r.waiting[0].ok();
  await tick();
  assert.equal(label(r.ctl.doc, "a"), "A2", "local is not replaced by what was sent");
  await r.advance(0);
  assert.equal(r.sent.length, 2);
  assert.ok(jsonEq(r.sent[1].ops[0].value, first), "the second save tests against the first one's doc");
  assert.equal(label(r.sent[1].ops[1].value, "a"), "A2");
  r.waiting[1].ok();
  await tick();
  assert.equal(r.ctl.getSnapshot().status, "saved");
});

test("the echo may arrive before the reply: it confirms, the later ok changes nothing, no false remote change", async () => {
  const r = rig();
  edit(r.ctl, "A1", "a", true);
  await r.advance(0);
  const sentDoc = r.sent[0].ops[1].value;
  r.ctl.setServer(structuredClone(sentDoc));
  assert.equal(r.ctl.getSnapshot().status, "saved");
  assert.equal(r.ctl.getSnapshot().notice, undefined);
  r.waiting[0].ok();
  await tick();
  await r.advance(5000);
  assert.equal(r.sent.length, 1);
  assert.equal(label(r.ctl.doc, "a"), "A1");
});

test("an update that doesn't change the value at the path is ignored", async () => {
  const r = rig();
  const before = r.ctl.getSnapshot();
  r.ctl.setServer(raw());
  assert.equal(r.ctl.getSnapshot(), before);
});

test("remote change while clean replaces the doc; while dirty it merges and saves", async () => {
  const r = rig();
  r.ctl.setServer(raw({ nodes: [...raw().nodes, { id: "c", kind: "database", label: "C", x: 700, y: 100 }] }));
  assert.deepEqual(r.ctl.doc.nodes.map((n) => n.id), ["a", "b", "c"]);
  assert.equal(r.ctl.getSnapshot().status, "saved");
  // dirty: the user renames a, the agent adds d
  edit(r.ctl, "Mine");
  const c = { id: "c", kind: "database", label: "C", x: 700, y: 100 };
  r.ctl.setServer(raw({ nodes: [...raw().nodes, c, { id: "d", kind: "service", label: "D", x: 700, y: 300 }] }));
  assert.equal(label(r.ctl.doc, "a"), "Mine");
  assert.ok(r.ctl.doc.nodes.some((n) => n.id === "d"));
  await r.advance(700);
  assert.equal(r.sent.length, 1);
  assert.ok(r.sent[0].ops[1].value.nodes.some((n: any) => n.id === "d"));
  assert.equal(label(r.sent[0].ops[1].value, "a"), "Mine");
});

test("both sides changed the same node: the user's version is kept and the user is told", () => {
  const r = rig();
  edit(r.ctl, "Mine");
  r.ctl.setServer(raw({ nodes: [{ id: "a", kind: "service", label: "Theirs", x: 100, y: 100 }, raw().nodes[1]] }));
  assert.equal(label(r.ctl.doc, "a"), "Mine");
  assert.match(r.ctl.getSnapshot().notice ?? "", /The agent changed 1 item you were editing; your version was kept/);
});

test("a remote change during a drag is held until the gesture ends", () => {
  const r = rig();
  const moved = (E.moveNodes(r.ctl.doc, ["a"], 16, 0) as { doc: DiagramDoc }).doc;
  r.ctl.preview(moved);
  r.ctl.setServer(raw({ nodes: [...raw().nodes, { id: "c", kind: "service", label: "C", x: 700, y: 100 }] }));
  assert.equal(r.ctl.doc.nodes.some((n) => n.id === "c"), false, "held");
  r.ctl.commit(moved, true);
  assert.ok(r.ctl.doc.nodes.some((n) => n.id === "c"), "applied after the gesture");
  assert.equal(r.ctl.doc.nodes.find((n) => n.id === "a")!.x, 116, "and the drag is kept");
});

test("a save refused by test: wait for the agent's value, merge, retry; three refusals make an error", async () => {
  const r = rig();
  edit(r.ctl, "Mine", "a", true);
  await r.advance(0);
  r.waiting[0].fail(REFUSED);
  await tick();
  assert.equal(r.ctl.getSnapshot().status, "unsaved");
  const theirs = raw({ nodes: [...raw().nodes, { id: "c", kind: "service", label: "C", x: 700, y: 100 }] });
  r.ctl.setServer(theirs);
  await r.advance(0);
  assert.equal(r.sent.length, 2);
  assert.deepEqual(r.sent[1].ops[0].value, theirs);
  assert.ok(r.sent[1].ops[1].value.nodes.some((n: any) => n.id === "c"));
  assert.equal(label(r.sent[1].ops[1].value, "a"), "Mine");
  // Without an update the state is fetched again after 2 s.
  r.waiting[1].fail(REFUSED);
  await tick();
  await r.advance(REFETCH_AFTER_MS - 1);
  assert.equal(r.refetched(), 0);
  r.setRefetch(raw({ nodes: [...theirs.nodes, { id: "d", kind: "service", label: "D", x: 700, y: 300 }] }));
  await r.advance(1);
  await tick();
  assert.equal(r.refetched(), 1);
  await r.advance(0);
  assert.equal(r.sent.length, 3);
  r.waiting[2].fail(REFUSED);
  await tick();
  const s = r.ctl.getSnapshot();
  assert.equal(s.status, "error");
  assert.match(s.reason ?? "", /keeps changing/);
  assert.equal(label(r.ctl.doc, "a"), "Mine", "the local doc is kept");
  r.ctl.retry();
  await tick();
  assert.equal(r.sent.length, 4);
});

test("other errors give an error status and keep the doc dirty", async () => {
  const r = rig();
  edit(r.ctl, "Mine", "a", true);
  await r.advance(0);
  r.waiting[0].fail("rate");
  await tick();
  assert.deepEqual([r.ctl.getSnapshot().status, r.ctl.getSnapshot().reason], ["error", 'diagram save from <Diagram path="diagram">: rate']);
  r.ctl.retry();
  await tick();
  assert.equal(r.sent.length, 2);
});

test("version 2 and readOnly never save and refuse setDoc", async () => {
  for (const r of [rig(raw({ version: 2 })), rig(raw(), { readOnly: true })]) {
    assert.equal(r.ctl.readOnly, true);
    assert.equal(r.ctl.commit(r.ctl.doc), false);
    assert.equal(r.ctl.setDoc(r.ctl.doc), false);
    assert.equal(r.ctl.getSnapshot().notice, READ_ONLY_MESSAGE);
    await r.advance(10_000);
    assert.equal(r.sent.length, 0);
  }
  assert.equal(rig(raw({ version: 2 })).ctl.doc.nodes.length, 2, "renders what it understands");
});

test("on the share link edits are local: status local, nothing is written", async () => {
  const r = rig(raw(), { caps: { enabled: false, reason: "Saving needs Forge" } });
  edit(r.ctl, "Mine", "a", true);
  await r.advance(10_000);
  assert.equal(r.sent.length, 0);
  assert.deepEqual([r.ctl.getSnapshot().status, r.ctl.getSnapshot().reason], ["local", "Saving needs Forge"]);
  assert.equal(label(r.ctl.doc, "a"), "Mine");
});

test("flush sends at once with the flush flag; an oversize doc is refused before sending", async () => {
  const r = rig();
  edit(r.ctl, "Mine");
  void r.ctl.flush(true);
  await tick();
  assert.equal(r.sent.length, 1);
  assert.equal(r.sent[0].flush, true);
  const big = rig();
  const bigDoc = { ...big.ctl.doc, nodes: Array.from({ length: 300 }, (_, i) => ({ id: `n${i}`, kind: "service", label: "x".repeat(200), x: i, y: i, data: { a: "y".repeat(1000) } })) };
  big.ctl.commit(bigDoc);
  await big.ctl.flush();
  assert.equal(big.sent.length, 0);
  assert.match(big.ctl.getSnapshot().reason ?? "", /too large to save \(max 128 KB\)/);
});

test("undo reverts the user's edit but keeps the agent's change", async () => {
  const r = rig();
  edit(r.ctl, "Mine");
  r.ctl.setServer(raw({ nodes: [...raw().nodes, { id: "c", kind: "service", label: "C", x: 700, y: 100 }] }));
  assert.equal(r.ctl.getSnapshot().canUndo, true);
  r.ctl.undo();
  assert.equal(label(r.ctl.doc, "a"), "A");
  assert.ok(r.ctl.doc.nodes.some((n) => n.id === "c"));
  r.ctl.redo();
  assert.equal(label(r.ctl.doc, "a"), "Mine");
});

test("setDoc validates and goes through the same save path", async () => {
  const r = rig();
  assert.equal(r.ctl.setDoc({ ...r.ctl.doc, edges: [{ id: "x", from: "a", to: "zz" }] }), false);
  assert.match(r.ctl.getSnapshot().notice ?? "", /unknown node/);
  assert.equal(r.ctl.setDoc((E.addNode(r.ctl.doc, "queue") as { doc: DiagramDoc }).doc), true);
  await r.advance(600);
  assert.equal(r.sent.length, 1);
});
