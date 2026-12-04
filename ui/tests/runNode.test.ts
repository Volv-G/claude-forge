import test from "node:test";
import assert from "node:assert/strict";
import { inputRows, nodeCost, nodeOfExec } from "../src/util/runNode.ts";
import type { GraphView } from "../src/api/types.ts";

test("an execution id names its node", () => {
  assert.equal(nodeOfExec("code#3"), "code");
  assert.equal(nodeOfExec("a-b_c#12"), "a-b_c");
  assert.equal(nodeOfExec("root"), "root");
  assert.equal(nodeOfExec("build/2/fix"), "build/2/fix"); // pre-v2 ids are their own node
  assert.equal(nodeOfExec(null), null);
  assert.equal(nodeOfExec(""), null);
});

const graph = {
  nodes: [
    {
      id: "review",
      kind: "agent",
      name: "review",
      inputs: [
        { name: "task", from: "pipeline.task", required: true },
        { name: "mode", literal: "strict", required: true },
        { name: "notes", required: false },
        { name: "enabled", special: true },
      ],
      outputs: [],
      config: {},
    },
  ],
  wires: [],
  pipeline_inputs: [],
  outputs: [],
} as unknown as GraphView;

test("inputs carry their wire source and recorded value", () => {
  const rows = inputRows(graph, "review", { task: "fix it", mode: "strict" });
  assert.deepEqual(
    rows.map((r) => [r.name, r.source, r.hasValue, r.required]),
    [
      ["task", "pipeline.task", true, true],
      ["mode", "literal", true, true],
      ["notes", undefined, false, false],
    ],
  );
  assert.equal(rows[0].value, "fix it");
});

test("the control input `enabled` shows only when wired or recorded", () => {
  assert.ok(!inputRows(graph, "review", {}).some((r) => r.name === "enabled"));
  assert.ok(inputRows(graph, "review", { enabled: true }).some((r) => r.name === "enabled" && r.hasValue));
});

test("recorded inputs the graph doesn't know still show, and no graph is fine", () => {
  const rows = inputRows(graph, "review", { task: 1, extra: [1, 2] });
  assert.deepEqual(rows.map((r) => r.name), ["task", "mode", "notes", "extra"]);
  assert.equal(rows[3].source, undefined);
  assert.deepEqual(inputRows(undefined, "x", { a: 1 }).map((r) => r.name), ["a"]);
  assert.deepEqual(inputRows(undefined, "x", undefined), []);
});

test("cost sums the activations", () => {
  assert.equal(nodeCost([{ agent: { cost_usd: 1.5 } }, {}, { agent: { cost_usd: 0.25 } }]), 1.75);
  assert.equal(nodeCost([]), 0);
});
