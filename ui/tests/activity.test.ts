import test from "node:test";
import assert from "node:assert/strict";
import { activityItems, type Activity } from "../src/util/activity.ts";

const empty: Activity = { runs: [], workers: [], primes: [], overseer: false };

test("idle or missing snapshot has no items", () => {
  assert.deepEqual(activityItems(null), []);
  assert.deepEqual(activityItems(empty), []);
});

test("aggregates runs, workers, primes and the overseer with links", () => {
  const items = activityItems({
    runs: [{ id: "r 1", pipeline: "build", project: "p", project_name: "Proj", paused: true }],
    workers: [
      { project: "p", project_name: "Proj", worker: "coder", place: "" },
      { project: "p", project_name: "Proj", worker: "coder", place: "coder/a" },
    ],
    primes: [{ project: "p", project_name: "Proj" }],
    overseer: true,
  });
  assert.deepEqual(items.map((i) => i.kind), ["run", "worker", "worker", "prime", "overseer"]);
  assert.equal(items[0].href, "#/runs/r%201");
  assert.equal(items[0].sub, "Proj · paused");
  assert.equal(items[1].href, "#/projects/p/agents/coder?place=main");
  assert.equal(items[1].sub, "Proj · main workspace");
  assert.equal(items[1].title, "coder");
  assert.equal(items[2].title, "coder@coder/a");
  assert.equal(items[2].href, "#/projects/p/agents/coder?place=coder%2Fa");
  assert.equal(items[3].href, "#/projects/p");
  assert.equal(items[4].href, "#/overseer");
  assert.equal(new Set(items.map((i) => i.key)).size, 5);
});

test("a labelled run shows the label with the pipeline as detail", () => {
  const [i] = activityItems({ ...empty, runs: [{ id: "r", pipeline: "build", label: "Fix it", project_name: "P" }] });
  assert.equal(i.title, "Fix it");
  assert.equal(i.sub, "build · P");
});
