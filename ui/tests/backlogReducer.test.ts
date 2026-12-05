import test from "node:test";
import assert from "node:assert/strict";
import type { Backlog, BacklogChange, BacklogItem } from "../src/api/types/index.ts";
import { backlogReducer, deriveState, initialBacklogState, pickNewer, spentOf } from "../src/util/backlogReducer.ts";

function item(id: string, status: BacklogItem["status"] = "queued", cost = 0): BacklogItem {
  return { id, title: id, status, attempts: cost ? [{ n: 1, cost_usd: cost }] : [], deps: [] } as unknown as BacklogItem;
}

function backlog(rev: number, items: BacklogItem[], extra: Partial<Backlog> = {}): Backlog {
  return { id: "main", project: "demo", title: "T", state: "active", settings: { keep_open: true }, brief: "", items: Object.fromEntries(items.map((i) => [i.id, i])), ledger: [], rev, ...extra } as unknown as Backlog;
}

const change = (b: Backlog, items: string[]): BacklogChange => ({ project: "demo", backlog: "main", rev: b.rev, items, state: b });

test("a snapshot sets the backlog; an older one does not replace a newer", () => {
  let s = backlogReducer(initialBacklogState, { type: "snapshot", backlog: backlog(5, [item("a")]) });
  assert.equal(s.backlog?.rev, 5);
  s = backlogReducer(s, { type: "snapshot", backlog: backlog(3, [item("a"), item("b")]) });
  assert.equal(s.backlog?.rev, 5);
  s = backlogReducer(s, { type: "refreshed", backlog: backlog(5, [item("a", "running")]) });
  assert.equal(s.backlog?.items.a.status, "running", "the same revision from a fetch wins (it has the derived fields)");
  assert.equal(pickNewer(null, backlog(1, [])).rev, 1);
});

test("a change replaces the backlog, adds what the stream doesn't carry and ignores old revisions", () => {
  let s = backlogReducer(initialBacklogState, { type: "snapshot", backlog: backlog(1, [item("a")], { derived_state: "active", spent_usd: 0 }) });
  s = backlogReducer(s, { type: "change", change: change(backlog(2, [item("a", "running", 1.5), item("b", "queued")]), ["a", "b"]) });
  assert.equal(s.backlog?.rev, 2);
  assert.equal(s.backlog?.items.b.ready, true, "a queued item is ready");
  assert.equal(s.backlog?.items.a.ready, false);
  assert.equal(s.backlog?.spent_usd, 1.5);
  assert.equal(s.backlog?.derived_state, "active");
  const stale = backlogReducer(s, { type: "change", change: change(backlog(2, []), []) });
  assert.equal(stale, s, "the same revision changes nothing");
  assert.equal(backlogReducer(s, { type: "change", change: change(backlog(1, []), []) }), s);
  // A change before any snapshot starts the state too.
  assert.equal(backlogReducer(initialBacklogState, { type: "change", change: change(backlog(7, [item("a")]), ["a"]) }).backlog?.rev, 7);
});

test("connection and reset", () => {
  let s = backlogReducer(initialBacklogState, { type: "connection", connected: true });
  assert.equal(s.connected, true);
  s = backlogReducer(backlogReducer(s, { type: "snapshot", backlog: backlog(1, []) }), { type: "reset" });
  assert.deepEqual(s, initialBacklogState);
});

test("derived state and cost", () => {
  assert.equal(deriveState(backlog(1, [item("a", "running")])), "active");
  assert.equal(deriveState(backlog(1, [item("a", "succeeded")])), "idle");
  assert.equal(deriveState(backlog(1, [item("a", "failed")], { settings: { keep_open: false } as Backlog["settings"] })), "done");
  assert.equal(deriveState(backlog(1, [item("a", "blocked")], { settings: { keep_open: false } as Backlog["settings"] })), "active", "blocked items keep it open");
  assert.equal(deriveState(backlog(1, [], { state: "paused" })), "paused");
  assert.equal(spentOf(backlog(1, [item("a", "failed", 1), item("b", "succeeded", 2.25)])), 3.25);
});
