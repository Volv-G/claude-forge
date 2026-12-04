import test from "node:test";
import assert from "node:assert/strict";
import { projectCost, projectCostTitle } from "../src/util/projectCost.ts";
import type { ChatStatus, RunSummary } from "../src/api/types/index.ts";

const status = (prime: number, runs?: number): ChatStatus => ({ busy: false, queued: 0, total_cost_usd: prime, runs_cost_usd: runs });
const run = (id: string, cost: number) => ({ id, cost_usd: cost }) as RunSummary;

test("total = Prime + all runs", () => {
  const c = projectCost(status(1.5), { a: run("a", 2), b: run("b", 0.25) });
  assert.deepEqual(c, { prime: 1.5, runs: 2.25, total: 3.75 });
});

test("falls back to the server's runs cost when no runs are loaded", () => {
  assert.equal(projectCost(status(1, 4), {}).total, 5);
  assert.equal(projectCost(status(1, 4), undefined).total, 5);
});

test("live run events win over the status figure", () => {
  assert.equal(projectCost(status(0, 99), { a: run("a", 3) }).runs, 3);
});

test("nothing known is zero", () => {
  assert.deepEqual(projectCost(null, {}), { prime: 0, runs: 0, total: 0 });
});

test("the tooltip names both parts", () => {
  const t = projectCostTitle(projectCost(status(12.34), { a: run("a", 5) }), (n) => `$${n.toFixed(2)}`);
  assert.match(t, /Total cost/);
  assert.match(t, /Prime \$12\.34/);
  assert.match(t, /runs \$5\.00/);
});
