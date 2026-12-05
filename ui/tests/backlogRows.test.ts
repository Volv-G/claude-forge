import test from "node:test";
import assert from "node:assert/strict";
import type { Backlog, BacklogItem, RunSummary, WorktreeInfo } from "../src/api/types/index.ts";
import { attemptOfRun, backlogCrumb, backlogOfRun, ledgerRows, runLine, runTone, worktreeChip } from "../src/util/backlog.ts";

test("the live line of an inner run", () => {
  const fmt = (n: number) => `$${n.toFixed(2)}`;
  const run = { id: "1a2b3c4d5e6f", status: "running", paused: false, counts: { succeeded: 2, skipped: 1, running: 1, pending: 1 }, cost_usd: 0.42 } as unknown as RunSummary;
  assert.equal(runLine(run, fmt), "run 1a2b3c4d · running, 3 of 5 steps · $0.42");
  assert.equal(runLine({ ...run, paused: true }, fmt), "run 1a2b3c4d · paused, 3 of 5 steps · $0.42");
  assert.equal(runLine({ ...run, status: "failed", cost_usd: 0 } as RunSummary, fmt), "run 1a2b3c4d · failed");
  assert.equal(runTone("running"), "st-running");
  assert.equal(runTone("cancelled"), "st-cancelled");
});

test("the worktree chip shows commits ahead and changed files", () => {
  const wt = { id: "coder/api", branch: "coder/api", base: "main", exists: true, ahead: 3, behind: 1, dirty: 2 } as unknown as WorktreeInfo;
  assert.deepEqual(worktreeChip("coder/api", wt), { text: "coder/api ↑3 ✎2", title: "Worktree coder/api (coder/api from main), 3 commits ahead, 1 behind, 2 changed files" });
  assert.equal(worktreeChip("coder/api", { ...wt, ahead: 0, dirty: 0 }).text, "coder/api");
  assert.match(worktreeChip("coder/api", { ...wt, ahead: 1, dirty: 0 }).title, /1 commit ahead.*clean/);
  assert.deepEqual(worktreeChip("coder/api"), { text: "coder/api", title: "Worktree coder/api" });
  assert.equal(worktreeChip("coder/api", { ...wt, exists: false }).text, "coder/api (gone)");
});

test("the ledger is listed newest first, notes apart", () => {
  const b = {
    ledger: [
      { item: "a", title: "A", status: "succeeded", summary: "done", at: "t1" },
      { item: "a", title: "A", summary: "moved the loader", at: "t2", note: true },
      { item: "b", title: "B", status: "failed", summary: "", at: "t3" },
    ],
  } as unknown as Backlog;
  assert.deepEqual(ledgerRows(b).map((r) => [r.item, r.kind, r.text]), [
    ["b", "failed", "failed"],
    ["a", "note", "moved the loader"],
    ["a", "succeeded", "done"],
  ]);
});

test("an inner run leads back to its backlog", () => {
  const ref = backlogOfRun({ origin: "backlog", label: "main/auth-api", project_id: "demo" });
  assert.deepEqual(ref, { project: "demo", backlog: "main", item: "auth-api" });
  assert.equal(backlogOfRun({ origin: "user", label: "main/x", project_id: "demo" }), null);
  assert.equal(backlogOfRun({ origin: "backlog", label: "nolabel", project_id: "demo" }), null);
  assert.deepEqual(backlogCrumb(ref!, 2), { label: "backlog main / #auth-api (attempt 2)", href: "#/projects/demo/backlogs/main", title: "Item auth-api of backlog main" });
  assert.equal(backlogCrumb(ref!, null).label, "backlog main / #auth-api");
  const b = { items: { "auth-api": { id: "auth-api", attempts: [{ n: 1, run_id: "r1" }, { n: 2, run_id: "r2" }] as BacklogItem["attempts"] } } } as unknown as Backlog;
  assert.equal(attemptOfRun(b, "auth-api", "r2"), 2);
  assert.equal(attemptOfRun(b, "auth-api", "zz"), null);
  assert.equal(attemptOfRun(null, "x", "r"), null);
});
