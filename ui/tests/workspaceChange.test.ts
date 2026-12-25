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

import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { WorkspaceFolderView } from "../src/components/project/WorkspaceFolderView.ts";

const noop = () => {};
const base = { workspace: "C:/work/old", canChange: true, editing: false, input: "C:/work/old", plan: null, working: false, err: null, onStart: noop, onInput: noop, onCheck: noop, onConfirm: noop, onCancel: noop };
const render = (o: object) => renderToStaticMarkup(h(WorkspaceFolderView, { ...base, ...o }));

test("the change button is shown only to users who can change", () => {
  assert.match(render({}), />change</);
  assert.doesNotMatch(render({ canChange: false }), />change</);
});

test("editing shows the input and a Check button that is disabled while the path is unchanged", () => {
  const same = render({ editing: true });
  assert.match(same, /aria-label="Workspace folder"/);
  assert.match(same, /<button[^>]*disabled=""[^>]*>Check</);
  const changed = render({ editing: true, input: "C:/work/new" });
  assert.match(changed, /value="C:\/work\/new"/);
  assert.doesNotMatch(changed, /<button[^>]*disabled=""[^>]*>Check</);
});

test("a plan shows warnings, worktrees and Confirm change instead of Check", () => {
  const html = render({ editing: true, input: "C:/work/new", plan });
  assert.match(html, /not a git repository/);
  assert.match(html, /coder\/feat \(2 commit\(s\) not merged\)/);
  assert.match(html, />Confirm change</);
  assert.doesNotMatch(html, />Check</);
});

test("an error line is shown", () => {
  assert.match(render({ err: "Prime is working; stop it first" }), /class="err-line small">Prime is working/);
});
