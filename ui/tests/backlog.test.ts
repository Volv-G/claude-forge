import test from "node:test";
import assert from "node:assert/strict";
import type { Backlog, BacklogItem } from "../src/api/types/index.ts";
import {
  attemptText,
  canReorder,
  concurrencyText,
  costText,
  countsOf,
  depsText,
  groupItems,
  itemActions,
  itemProblem,
  parseIds,
  placeText,
  policyText,
  progressOf,
  progressText,
  reorderedIds,
  startOrder,
  workText,
} from "../src/util/backlog.ts";
import { backlogHref, parseRoute } from "../src/util/routes.ts";
import { failurePolicyOf, formOf, inputOf, patchOf, parseLanes } from "../src/util/backlogForm.ts";

function item(id: string, extra: Partial<BacklogItem> = {}): BacklogItem {
  return {
    id,
    title: id.toUpperCase(),
    work: { pipeline: { name: "dev-loop", arguments: { task: "t" } } },
    place: "main",
    deps: [],
    priority: 0,
    position: 0,
    max_attempts: 1,
    status: "queued",
    attempts: [],
    created_by: "u",
    created_at: "2026-01-01T00:00:00Z",
    ...extra,
  } as BacklogItem;
}

test("items start by priority, then position, then id", () => {
  const items = [item("c", { position: 1 }), item("b", { priority: -1, position: 5 }), item("a", { position: 1 }), item("d")];
  assert.deepEqual(startOrder(items).map((i) => i.id), ["b", "d", "a", "c"]);
});

test("groups follow the design and drop the empty ones", () => {
  const items = [
    item("r", { status: "running" }),
    item("m", { status: "merging" }),
    item("w", { status: "waiting_for_human" }),
    item("x", { status: "merge_conflict" }),
    item("q", { status: "queued", ready: true }),
    item("n", { status: "queued", ready: false }),
    item("b", { status: "blocked" }),
    item("d", { status: "succeeded" }),
    item("f", { status: "failed" }),
    item("s", { status: "skipped" }),
    item("c", { status: "cancelled" }),
  ];
  const groups = groupItems(items);
  assert.deepEqual(groups.map((g) => [g.label, g.items.map((i) => i.id).sort()]), [
    ["Running", ["m", "r"]],
    ["Waiting for you", ["w", "x"]],
    ["Ready", ["q"]],
    ["Blocked", ["b"]],
    ["Queued", ["n"]],
    ["Done", ["d"]],
    ["Failed, skipped, cancelled", ["c", "f", "s"]],
  ]);
  assert.deepEqual(groupItems([item("a", { status: "succeeded" })]).map((g) => g.key), ["done"]);
  assert.deepEqual(groupItems([]), []);
  // A queued item without the derived flag is ready.
  assert.equal(groupItems([item("a")])[0].label, "Ready");
});

test("progress counts and text", () => {
  const counts = countsOf([item("a", { status: "succeeded" }), item("b", { status: "running" }), item("c", { status: "queued" }), item("d", { status: "blocked" }), item("e", { status: "failed" }), item("f", { status: "merge_conflict" })]);
  const p = progressOf(counts);
  assert.deepEqual(p, { total: 6, done: 1, running: 1, waiting: 1, queued: 2, ended: 1 });
  assert.equal(progressText(p), "1 of 6 done · 1 running · 1 waiting for you · 1 failed or skipped");
  assert.equal(progressText(progressOf({})), "0 of 0 done");
});

test("dragging reorders the queued items among themselves", () => {
  const items = [item("run", { status: "running" }), item("a", { position: 1 }), item("b", { position: 2 }), item("c", { position: 3, status: "blocked" }), item("d", { position: 4 })];
  assert.deepEqual(reorderedIds(items, "d", "a"), ["d", "a", "b", "c"], "dropped on an earlier row: before it");
  assert.deepEqual(reorderedIds(items, "a", "c"), ["b", "c", "a", "d"], "dropped on a later row: after it");
  assert.equal(reorderedIds(items, "a", "a"), null);
  assert.equal(reorderedIds(items, "run", "a"), null, "a started item doesn't move");
  assert.equal(reorderedIds(items, "a", "run"), null);
  assert.ok(canReorder(item("x", { status: "blocked" })) && !canReorder(item("x", { status: "succeeded" })));
});

test("row actions follow the status", () => {
  const keys = (i: BacklogItem) => itemActions(i).map((a) => a.key);
  assert.deepEqual(keys(item("a", { status: "running" })), ["edit", "cancel"]);
  assert.deepEqual(keys(item("a")), ["edit", "cancel", "remove"]);
  assert.deepEqual(keys(item("a", { status: "failed" })), ["retry", "skip", "edit", "remove"]);
  assert.deepEqual(keys(item("a", { status: "waiting_for_human", worktree: "coder/x" })), ["merge", "keep", "retry", "skip", "cancel", "edit"]);
  assert.deepEqual(keys(item("a", { status: "waiting_for_human" })), ["retry", "skip", "cancel", "edit"], "no merge without a worktree");
  assert.deepEqual(keys(item("a", { status: "succeeded" })), ["edit", "remove"]);
  assert.match(itemActions(item("a", { title: "Login" })).find((a) => a.key === "remove")!.confirm!, /Remove “Login”/);
});

test("texts of an item", () => {
  assert.equal(depsText(item("a")), "");
  assert.equal(depsText(item("a", { deps: [{ item: "x", on_fail: "wait" }, { item: "y", on_fail: "skip" }] })), "after #x, #y (skip if it fails)");
  assert.equal(attemptText(item("a")), "");
  assert.equal(attemptText(item("a", { max_attempts: 3, attempts: [{ n: 1 }, { n: 2 }] as BacklogItem["attempts"] })), "attempt 2/3");
  assert.equal(placeText("main"), "main workspace");
  assert.equal(placeText({ new_worktree: { role: "coder", name: "api" } }), "new worktree api (coder)");
  assert.equal(placeText({ worktree: { id: "coder/x" } }), "worktree coder/x");
  assert.equal(workText({ pipeline: { name: "dev-loop", arguments: {} } }), "pipeline dev-loop");
  assert.equal(workText({ role: { role: "designer", prompt: "Design\n  the thing" } }), "designer: Design the thing");
  assert.equal(policyText({ retry: { max: 2, then: "ask" } }), "retry 2×, then ask");
  assert.equal(policyText("on_success"), "on success");
  assert.equal(policyText(null), "");
});

test("cost, concurrency and ids", () => {
  const fmt = (n: number) => `$${n.toFixed(2)}`;
  assert.equal(costText({ spent_usd: 4.2, settings: { budget_usd: 20 } }, fmt), "$4.20 / $20.00");
  assert.equal(costText({ settings: {} }, fmt), "$0.00");
  const b = { settings: { max_concurrency: 3 }, items: { a: item("a", { status: "running" }), b: item("b", { status: "merging" }), c: item("c") } } as unknown as Backlog;
  assert.equal(concurrencyText(b), "2/3");
  assert.deepEqual(parseIds("#a, b  a\nc"), ["a", "b", "c"]);
});

test("the item form builds requests", () => {
  assert.equal(itemProblem({ title: " ", kind: "pipeline", pipeline: "p", role: "", prompt: "" }), "Give the item a title.");
  assert.equal(itemProblem({ title: "t", kind: "role", pipeline: "", role: "coder", prompt: "" }), "Name a role and write what it should do.");
  assert.equal(itemProblem({ title: "t", kind: "pipeline", pipeline: "dev-loop", role: "", prompt: "" }), null);
  const form = { ...formOf(item("a")), title: "Build the API", args: '{"task": "do it"}', deps: "design, ui", place: "new_worktree" as const, placeRole: "coder", lane: "backend", onFailure: "retry 3", merge: "on_success" };
  assert.deepEqual(inputOf(form), {
    id: "a",
    title: "Build the API",
    place: { new_worktree: { role: "coder" } },
    deps: ["design", "ui"],
    priority: 0,
    max_attempts: 1,
    pipeline: "dev-loop",
    arguments: { task: "do it" },
    lane: "backend",
    on_failure: { retry: { max: 3, then: "ask" } },
    merge: "on_success",
  });
  assert.throws(() => inputOf({ ...form, args: "[1]" }), /JSON object/);
  assert.deepEqual(inputOf({ ...formOf(item("a")), id: "", kind: "role", role: "coder", prompt: " do x ", title: "T" }).role, "coder");
  assert.equal(failurePolicyOf(""), undefined);
  assert.equal(failurePolicyOf("skip"), "skip");
});

test("an edit sends only what changed", () => {
  const it = item("a", { deps: [{ item: "x", on_fail: "skip" }], lane: "ui", priority: 2 });
  const old = formOf(it);
  assert.deepEqual(patchOf(old, old, it), {});
  assert.deepEqual(patchOf({ ...old, title: "New", priority: "5" }, old, it), { title: "New", priority: 5 });
  // Keeping a dependency keeps how a failure of it is handled.
  assert.deepEqual(patchOf({ ...old, deps: "x, y" }, old, it), { deps: { set: [{ item: "x", on_fail: "skip" }, { item: "y", on_fail: "wait" }] } });
  assert.deepEqual(patchOf({ ...old, lane: "" }, old, it), { lane: "" });
  const w = patchOf({ ...old, pipeline: "design-loop" }, old, it);
  assert.deepEqual(w.work, { pipeline: { name: "design-loop", arguments: { task: "t" } } });
  assert.equal(w.place, undefined);
  assert.deepEqual(patchOf({ ...old, place: "worktree", worktree: "coder/x" }, old, it).place, { worktree: { id: "coder/x" } });
});

test("lane settings parse", () => {
  assert.deepEqual(parseLanes("backend=2, ui = 1"), { backend: 2, ui: 1 });
  assert.deepEqual(parseLanes(""), {});
  assert.throws(() => parseLanes("backend"), /name=number/);
  assert.throws(() => parseLanes("a=0"), /name=number/);
});

test("the backlog route", () => {
  assert.equal(backlogHref("demo", "main"), "#/projects/demo/backlogs/main");
  const r = parseRoute("#/projects/de%20mo/backlogs/main");
  assert.deepEqual(r.route, { kind: "backlog", projectId: "de mo", backlog: "main" });
  assert.equal(r.section, "projects");
});
