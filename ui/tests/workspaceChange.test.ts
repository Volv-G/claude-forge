import test from "node:test";
import assert from "node:assert/strict";
import { canCheckWorkspace, workspaceConfirmFlags, workspaceConfirmations } from "../src/util/workspaceChange.ts";

const plan = { workspace: "C:/work/new", previous: "C:/work/old", warnings: ["not a git repository"], worktrees: [{ id: "coder/feat", detail: "2 commit(s) not merged" }], shared_with: [] as string[] };

test("confirmations list warnings, worktrees and sharing", () => {
  const c = workspaceConfirmations(plan);
  assert.equal(c.length, 2);
  assert.equal(c[0], "not a git repository");
  assert.match(c[1], /coder\/feat \(2 commit\(s\) not merged\)/);
  assert.match(workspaceConfirmations({ ...plan, warnings: [], worktrees: [], shared_with: ["Other (other)"] })[0], /already the workspace of: Other/);
  assert.deepEqual(workspaceConfirmations({ ...plan, warnings: [], worktrees: [] }), []);
});

test("the second call sends only the flags the plan asked for", () => {
  assert.deepEqual(workspaceConfirmFlags(plan), { abandon_worktrees: true });
  assert.deepEqual(workspaceConfirmFlags({ ...plan, worktrees: [], shared_with: ["Other (other)"] }), { allow_shared: true });
  assert.deepEqual(workspaceConfirmFlags({ ...plan, worktrees: [] }), {});
});

test("Save needs a changed, non-empty path", () => {
  assert.equal(canCheckWorkspace("  ", "C:/a"), false);
  assert.equal(canCheckWorkspace("C:/a", "C:/a"), false);
  assert.equal(canCheckWorkspace(" C:/b ", "C:/a"), true);
});
