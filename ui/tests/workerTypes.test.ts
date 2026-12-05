import test from "node:test";
import assert from "node:assert/strict";
import { overrideLines, suggestWorkerName, typeBadge } from "../src/util/workerTypes.ts";
import type { Worker, WorkerType } from "../src/api/types/index.ts";

const types: WorkerType[] = [
  { id: "coder", display_name: "Coder", summary: "s", role: "r", model: "sonnet", permission_mode: "acceptEdits", allowed_tools: ["Read", "Edit"], disallowed_tools: [] },
  { id: "auditor", display_name: "Auditor", summary: "s", role: "r", model: "opus", allowed_tools: ["Read"], disallowed_tools: ["Edit"] },
];
const worker = (over: Partial<Worker>): Worker => ({ name: "coder", role: "", allowed_tools: [], disallowed_tools: [], instances: {}, created_at: "", busy: false, ...over });

test("picker name suffixing", () => {
  assert.equal(suggestWorkerName("auditor", []), "auditor");
  assert.equal(suggestWorkerName("auditor", ["coder"]), "auditor");
  assert.equal(suggestWorkerName("auditor", ["auditor"]), "auditor-2");
  assert.equal(suggestWorkerName("auditor", ["auditor", "auditor-2"]), "auditor-3");
});

test("type badge", () => {
  assert.deepEqual(typeBadge(worker({}), types), { text: "custom", unknown: false, custom: true });
  assert.deepEqual(typeBadge(worker({ type: "coder" }), types), { text: "type coder", unknown: false });
  assert.deepEqual(typeBadge(worker({ name: "audit-ui", type: "auditor" }), types), { text: "type auditor", unknown: false });
  assert.deepEqual(typeBadge(worker({ type: "gone" }), types), { text: "unknown type gone", unknown: true });
  assert.deepEqual(typeBadge(worker({ type: "gone" }), []), { text: "type gone", unknown: false });
});

test("overrides are listed next to the built-in value", () => {
  assert.deepEqual(overrideLines(worker({ type: "coder" }), types), []);
  assert.deepEqual(overrideLines(worker({ type: "coder", permission_mode: "acceptEdits", model: "sonnet" }), types), []);
  assert.deepEqual(overrideLines(worker({ type: "coder", permission_mode: "bypassPermissions", model: "opus", allowed_tools: ["Read"] }), types), [
    "model: opus (built-in: sonnet)",
    "permission: bypassPermissions (built-in: acceptEdits)",
    "allowed tools: Read (built-in: Read, Edit)",
  ]);
  assert.deepEqual(overrideLines(worker({ name: "a", type: "auditor", permission_mode: "plan" }), types), ["permission: plan (built-in: default)"]);
  assert.deepEqual(overrideLines(worker({ type: "gone", model: "x" }), types), []);
  assert.deepEqual(overrideLines(worker({ model: "x" }), types), []);
});
