import test from "node:test";
import assert from "node:assert/strict";
import { agentHref, busyInstances, entriesSince, execHref, sortInstances, tailEntries, workerStatusLine } from "../src/util/agents.ts";
import type { InstanceActivity, LogEntry, Worker } from "../src/api/types/index.ts";

const inst = (worktree: string, busy: boolean, last?: string): InstanceActivity => ({
  worktree,
  busy,
  session_id: null,
  current: null,
  recent: last ? [{ status: "succeeded", awaiting_human: false, cost_usd: 0, turns: 1, summary: "", started_at: last }] : [],
  totals: { executions: 0, cost_today_usd: 0, cost_total_usd: 0 },
  last_used_at: null,
});

test("instances: busy first, then most recent, then main before worktrees", () => {
  const sorted = sortInstances([inst("", false, "2026-12-01T10:00:00Z"), inst("coder/a", true, "2026-11-01T10:00:00Z"), inst("coder/b", false, "2026-12-02T10:00:00Z"), inst("coder/c", false)]);
  assert.deepEqual(sorted.map((i) => i.worktree), ["coder/a", "coder/b", "", "coder/c"]);
});

const worker = (busy: Record<string, boolean>): Pick<Worker, "name" | "instances" | "busy"> => ({
  name: "coder",
  busy: Object.values(busy).some(Boolean),
  instances: Object.fromEntries(Object.entries(busy).map(([k, b]) => [k, { busy: b }])),
});

test("worker status line counts busy instances and lists places", () => {
  assert.equal(workerStatusLine(worker({ "": false, "coder/a": false })), null);
  const one = workerStatusLine(worker({ "": true, "coder/a": false }))!;
  assert.equal(one.text, "coder · 1 working");
  assert.equal(one.tooltip, "working in: main workspace");
  const two = workerStatusLine(worker({ "": true, "coder/pages": true, "coder/triggers": false }))!;
  assert.equal(two.text, "coder · 2 working");
  assert.equal(two.tooltip, "working in: coder/pages, main workspace");
  assert.deepEqual(busyInstances(worker({ "coder/z": true, "coder/a": true })), ["coder/a", "coder/z"]);
});


const e = (seq: number, kind: string, ts = "2026-12-01T10:00:00Z") => ({ seq, ts, kind, text: "x" }) as unknown as LogEntry;

test("tail drops chat notices and keeps the last n", () => {
  const entries = [e(1, "notice"), ...Array.from({ length: 60 }, (_, i) => e(i + 2, "agent_text"))];
  const tail = tailEntries(entries, 50);
  assert.equal(tail.length, 50);
  assert.equal(tail[0].seq, 12);
  assert.equal(tail.at(-1)!.seq, 61);
});

test("entriesSince keeps the current turn", () => {
  const entries = [e(1, "agent_text", "2026-12-01T10:00:00Z"), e(2, "agent_text", "2026-12-01T10:05:00Z")];
  assert.deepEqual(entriesSince(entries, "2026-12-01T10:02:00Z").map((x) => x.seq), [2]);
  assert.equal(entriesSince(entries, undefined).length, 2);
});

test("hrefs are encoded", () => {
  assert.equal(agentHref("my proj", "coder"), "#/projects/my%20proj/agents/coder");
  assert.equal(execHref("r1", "code#2"), "#/runs/r1?exec=code%232");
  assert.equal(execHref("r1"), "#/runs/r1");
});

const wk = (instances: Record<string, { labels?: string[]; session_id?: string }>) => ({ instances });

test("instance labels: per instance, union for the filter, case-insensitive", async () => {
  const { allInstanceLabels, filterWorkers, instanceLabels, workerHasLabel, activeFilter } = await import("../src/util/agents.ts");
  const a = wk({ "": { labels: ["UI"] }, "coder/triggers": { labels: ["trigger system", "ui"] } });
  const b = wk({ "coder/x": { session_id: "s" } });
  const c = wk({});
  assert.deepEqual(instanceLabels(a, ""), ["UI"]);
  assert.deepEqual(instanceLabels(a, "coder/triggers"), ["trigger system", "ui"]);
  assert.deepEqual(instanceLabels(a, "coder/nope"), []);
  assert.deepEqual(allInstanceLabels([a, b, c]), ["trigger system", "UI"]);
  assert.ok(workerHasLabel(a, "TRIGGER SYSTEM") && !workerHasLabel(b, "ui"));
  // A worker is shown when any of its instances matches.
  assert.deepEqual(filterWorkers([a, b, c], "ui"), [a]);
  assert.deepEqual(filterWorkers([a, b, c], null), [a, b, c]);
  assert.equal(activeFilter(["UI"], "ui"), "ui");
  assert.equal(activeFilter(["UI"], "gone"), null);
  assert.equal(activeFilter([], null), null);
});

import { instanceAnchor, workerInstanceKeys, workersText } from "../src/util/agents.ts";

test("workerInstanceKeys: main + sessions + owned worktrees, unique, main first", () => {
  const w = { name: "coder", instances: { "": { session_id: "a" }, "coder/x": { session_id: "b" }, "reviewer/y": {} } } as unknown as Worker;
  const wts = [
    { id: "coder/x", worker: "coder" },
    { id: "coder/z", worker: "coder" },
    { id: "other/q", worker: "other" },
  ];
  assert.deepEqual(workerInstanceKeys(w, wts), ["", "coder/x", "coder/z", "reviewer/y"]);
  assert.deepEqual(workerInstanceKeys({ name: "reviewer", instances: {} } as unknown as Worker, wts), [""]);
});

test("agentHref with a place and anchors", () => {
  assert.equal(agentHref("p", "coder", ""), "#/projects/p/agents/coder?place=main");
  assert.equal(agentHref("p", "coder", "coder/x"), "#/projects/p/agents/coder?place=coder%2Fx");
  assert.equal(instanceAnchor(""), "instance-main");
  assert.equal(instanceAnchor("coder/x"), "instance-coder_x");
  assert.equal(workersText(1), "1 worker");
  assert.equal(workersText(3), "3 workers");
});

import { workersSummary } from "../src/util/agents.ts";

test("workersSummary counts busy instances", () => {
  const w = { instances: { "": { busy: true }, "c/x": { busy: true }, "c/y": {} }, busy: true } as unknown as Worker;
  assert.equal(workersSummary(w, ["", "c/x", "c/y"]), "3 workers · 2 working");
  assert.equal(workersSummary({ instances: {}, busy: false } as unknown as Worker, [""]), "1 worker");
  assert.equal(workersSummary({ instances: {}, busy: true } as unknown as Worker, [""]), "1 worker · 1 working");
});

import { placeLabel, rolesSummary, workerLabel, workerPlaces } from "../src/util/agents.ts";

test("workers are named <role> (main workspace) or <role>@<worktree>", () => {
  assert.equal(workerLabel("coder", ""), "coder");
  assert.equal(workerLabel("coder", undefined), "coder");
  assert.equal(workerLabel("coder", "coder/x"), "coder@coder/x");
  assert.equal(placeLabel(""), "main workspace");
  assert.equal(placeLabel("coder/x"), "coder/x");
});

test("rolesSummary counts roles and their workers separately", () => {
  assert.equal(rolesSummary(1, 1), "1 role · 1 worker");
  assert.equal(rolesSummary(2, 5), "2 roles · 5 workers");
});

test("workerPlaces: main, owned worktrees, other roles' worktrees and gone ones", () => {
  const wts = [
    { id: "coder/x", worker: "coder" },
    { id: "coder/y", worker: "coder" },
  ];
  const coder = { name: "coder", instances: { "": {}, "coder/x": { session_id: "s" } } } as unknown as Worker;
  assert.deepEqual(
    workerPlaces(coder, wts).map((p) => [p.key, p.kind]),
    [["", "main"], ["coder/x", "owned"], ["coder/y", "owned"]],
  );
  // A reviewer working in the coder's worktree, plus a memory left from a worktree that is gone.
  const reviewer = { name: "reviewer", instances: { "coder/x": { session_id: "s" }, "coder/old": { session_id: "t" } } } as unknown as Worker;
  const places = workerPlaces(reviewer, wts);
  assert.deepEqual(places.map((p) => [p.key, p.kind]), [["", "main"], ["coder/old", "gone"], ["coder/x", "shared"]]);
  assert.equal(places[2].worktree?.worker, "coder");
});
