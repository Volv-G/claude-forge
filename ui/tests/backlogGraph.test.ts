import test from "node:test";
import assert from "node:assert/strict";
import type { BacklogItem } from "../src/api/types/index.ts";
import { backlogLayout, backlogNodeStates, depWireId, graphKey, graphStatus } from "../src/util/backlogGraph.ts";

function item(id: string, deps: string[] = [], extra: Partial<BacklogItem> = {}): BacklogItem {
  return { id, title: id.toUpperCase(), status: "queued", attempts: [], deps: deps.map((d) => ({ item: d, on_fail: "wait" })), ...extra } as unknown as BacklogItem;
}

test("items are nodes and dependencies are edges from the dependency", () => {
  const items = [item("design"), item("api", ["design"], { lane: "backend" }), item("ui", ["design", "api"]), item("lost", ["nope"])];
  const l = backlogLayout(items);
  assert.deepEqual(l.nodes.map((n) => n.id), ["design", "api", "ui", "lost"]);
  assert.deepEqual(l.wires.map((w) => [w.id, w.from, w.to, w.back]), [
    [depWireId("design", "api"), "design", "api", false],
    [depWireId("design", "ui"), "design", "ui", false],
    [depWireId("api", "ui"), "api", "ui", false],
  ]);
  assert.equal(l.nodes[1].sub, "#api · lane backend");
  // Left to right: a dependency lies left of its dependent.
  const x = (id: string) => l.positions.get(id)!.x;
  assert.ok(x("design") < x("api") && x("api") < x("ui"));
  assert.ok(l.nodes.every((n) => n.ports.has("in:in") && n.ports.has("out:out")));
});

test("the layout key follows the structure, not the statuses", () => {
  const a = [item("a"), item("b", ["a"])];
  const same = [item("b", ["a"], { status: "running" }), item("a", [], { status: "succeeded" })];
  assert.equal(graphKey(a), graphKey(same));
  assert.notEqual(graphKey(a), graphKey([item("a"), item("b")]));
  assert.equal(backlogLayout(a).key, backlogLayout(same).key);
});

test("statuses are drawn with the run graph's colours", () => {
  assert.deepEqual(
    ["queued", "blocked", "running", "merging", "waiting_for_human", "succeeded", "failed", "merge_conflict", "skipped", "cancelled"].map((s) => graphStatus(s as BacklogItem["status"])),
    ["pending", "pending", "running", "running", "pending", "succeeded", "failed", "failed", "skipped", "cancelled"],
  );
  const states = backlogNodeStates([
    item("a", [], { status: "waiting_for_human", attempts: [{ n: 1, started_at: "s", ended_at: "e" }] as BacklogItem["attempts"], max_attempts: 2 }),
    item("b", ["a"], { status: "blocked" }),
    item("c", [], { status: "running", attempts: [{ n: 1, started_at: "s" }] as BacklogItem["attempts"] }),
  ]);
  assert.deepEqual(states.get("a"), { count: 1, status: "pending", started_at: "s", ended_at: "e", note: "waiting for you · attempt 1/2" });
  assert.equal(states.get("b")?.count, 0, "an item that never started is drawn dim");
  assert.equal(states.get("b")?.note, "blocked");
  assert.equal(states.get("c")?.ended_at, undefined);
});
