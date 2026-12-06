import test from "node:test";
import assert from "node:assert/strict";
import type { Execution, Run, RunParent, RunSummary } from "../src/api/types/index.ts";
import { groupRuns, parentNodeHref, runCostInclSubRuns, subPipelineNodeState, subRunCrumbs, subRunText, subRunsCost, subRunsLabel } from "../src/util/subruns.ts";
import { parseRoute } from "../src/util/routes.ts";

function summary(id: string, extra: Partial<RunSummary> = {}): RunSummary {
  return { id, pipeline_name: "p", status: "running", paused: false, created_at: `2026-12-05T00:00:0${id.length % 10}Z`, workspace: "w", counts: {}, cost_usd: 0, ...extra };
}

function parent(run_id: string, exec_id: string, depth: number, chain: string[]): RunParent {
  return { run_id, exec_id, depth, chain };
}

test("the back action links to the parent with the node focused", () => {
  const href = parentNodeHref(parent("r 1", "build#2", 1, ["feature"]));
  assert.equal(href, "#/runs/r%201?focus=build&exec=build%232");
  const r = parseRoute(href).route;
  assert.deepEqual(r, { kind: "run", runId: "r 1", focus: "build", exec: "build#2", msg: null, review: null });
});

test("a sub-run's crumb walks its ancestors, outermost first", () => {
  const top = summary("top", { pipeline_name: "feature" });
  const mid = summary("mid", { pipeline_name: "dev-loop", parent: parent("top", "build#1", 1, ["feature"]) });
  const byId = new Map([top, mid].map((r) => [r.id, r]));
  // The run being viewed is a grandchild: its parent is `mid`, run by node `fix#3` of mid.
  const crumbs = subRunCrumbs(parent("mid", "fix#3", 2, ["feature", "dev-loop"]), byId);
  assert.deepEqual(crumbs, [
    { label: "feature (run)", href: "#/runs/top?focus=build&exec=build%231", title: "top" },
    { label: "build (sub-run, dev-loop)", href: "#/runs/mid?focus=fix&exec=fix%233", title: "mid" },
  ]);
});

test("a labelled top-level parent is named by its label", () => {
  const top = summary("top", { pipeline_name: "feature", label: "login form" });
  const crumbs = subRunCrumbs(parent("top", "dev#1", 1, ["feature"]), new Map([["top", top]]));
  assert.equal(crumbs[0].label, "login form (run)");
});

test("an ancestor not loaded yet ends the crumb with a name from the chain", () => {
  assert.deepEqual(subRunCrumbs(parent("top", "dev#1", 1, ["feature"]), new Map()), [{ label: "feature (run)", href: "#/runs/top?focus=dev&exec=dev%231", title: "top" }]);
  const c = subRunCrumbs(parent("mid", "fix#1", 2, ["feature", "dev-loop"]), new Map());
  assert.equal(c.length, 1);
  assert.equal(c[0].label, "dev-loop (sub-run)");
  assert.equal(subRunCrumbs(undefined, new Map()).length, 0);
});

test("the crumb walks at most 4 levels, even through a cycle in the data", () => {
  const a = summary("a", { parent: parent("b", "x#1", 1, []) });
  const b = summary("b", { parent: parent("a", "y#1", 1, []) });
  const crumbs = subRunCrumbs(parent("a", "z#1", 1, []), new Map([a, b].map((r) => [r.id, r])));
  assert.equal(crumbs.length, 4);
});

test("sub-runs are grouped under their top-level run with costs added", () => {
  const top = summary("top", { cost_usd: 1 });
  const other = summary("other", { cost_usd: 0.5 });
  const c1 = summary("c1", { cost_usd: 2, created_at: "2026-12-05T01:00:00Z", parent: parent("top", "dev#1", 1, ["p"]) });
  const c2 = summary("c2", { cost_usd: 3, created_at: "2026-12-05T02:00:00Z", parent: parent("top", "dev#2", 1, ["p"]) });
  const g1 = summary("g1", { cost_usd: 4, parent: parent("c1", "fix#1", 2, ["p", "p"]) });
  // Newest first as the server lists them; sub-runs interleaved.
  const groups = groupRuns([c2, g1, top, c1, other]);
  assert.deepEqual(
    groups.map((g) => g.run.id),
    ["top", "other"],
  );
  const [t, o] = groups;
  assert.equal(t.direct, 2);
  assert.equal(t.cost, 10);
  assert.deepEqual(
    t.subRuns.map((s) => [s.run.id, s.depth]),
    [
      ["c1", 1],
      ["g1", 2],
      ["c2", 1],
    ],
  );
  assert.equal(o.direct, 0);
  assert.equal(o.subRuns.length, 0);
  assert.equal(o.cost, 0.5);
});

test("a sub-run whose parent isn't listed stays a row of its own", () => {
  const orphan = summary("c", { cost_usd: 2, parent: parent("gone", "dev#1", 1, ["p"]) });
  const groups = groupRuns([orphan]);
  assert.equal(groups.length, 1);
  assert.equal(groups[0].run.id, "c");
});

test("sub-run labels and costs", () => {
  assert.equal(subRunsLabel(1), "1 sub-run");
  assert.equal(subRunsLabel(2), "2 sub-runs");
  const runs = [summary("top"), summary("a", { cost_usd: 1, parent: parent("top", "d#1", 1, []) }), summary("b", { cost_usd: 2, parent: parent("a", "e#1", 2, []) })];
  assert.equal(subRunsCost("top", runs), 3);
  assert.equal(subRunsCost("b", runs), 0);
});

function exec(id: string, extra: Partial<Execution> = {}): Execution {
  return { id, node_id: id.split("#")[0], name: id, kind: "subpipeline", status: "running", depends_on: [], inputs: null, outputs: null, attempt: 1, max_attempts: 1, ...extra };
}

test("a run's total adds its sub-runs, live or from the summaries", () => {
  const run = {
    id: "top",
    executions: {
      "code#1": { ...exec("code#1"), kind: "agent", agent: { cost_usd: 1 } },
      "dev#1": exec("dev#1", { subrun: { run_id: "c1", pipeline: "dev-loop", status: "running", cost_usd: 2 } }),
    },
  } as unknown as Run;
  assert.deepEqual(runCostInclSubRuns(run, null), { own: 1, sub: 2 });
  // The summaries also count grandchildren and earlier attempts.
  const sums = [summary("c0", { cost_usd: 0.5, parent: parent("top", "dev#1", 1, []) }), summary("c1", { cost_usd: 2, parent: parent("top", "dev#1", 1, []) }), summary("g", { cost_usd: 1, parent: parent("c1", "x#1", 2, []) })];
  assert.deepEqual(runCostInclSubRuns(run, sums), { own: 1, sub: 3.5 });
});

test("a sub-pipeline node shows its sub-run's status and running nodes", () => {
  const e = exec("dev#1", { subrun: { run_id: "c1", pipeline: "dev-loop", status: "running", active: ["review#2", "tests#2"], cost_usd: 0 } });
  assert.deepEqual(subPipelineNodeState(e), { status: "running", note: "review#2 · tests#2" });
  const failed = exec("dev#1", { status: "running", subrun: { run_id: "c1", pipeline: "dev-loop", status: "failed", cost_usd: 0 } });
  assert.deepEqual(subPipelineNodeState(failed), { status: "failed", note: undefined });
  const sup = exec("dev#1", { status: "superseded", subrun: { run_id: "c1", pipeline: "dev-loop", status: "cancelled", cost_usd: 0 } });
  assert.equal(subPipelineNodeState(sup).status, "superseded");
  assert.deepEqual(subPipelineNodeState(exec("dev#1", { status: "pending" })), { status: "pending" });
});

test("the inspector line names the sub-run, its pipeline and what runs", () => {
  assert.equal(subRunText({ run_id: "c1", pipeline: "dev-loop", status: "running", active: ["review#2"], cost_usd: 0 }), "Sub-run: c1 · dev-loop · running review#2");
  assert.equal(subRunText({ run_id: "c1", pipeline: "dev-loop", status: "succeeded", cost_usd: 0 }), "Sub-run: c1 · dev-loop · succeeded");
});
