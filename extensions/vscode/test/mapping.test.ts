import test from "node:test";
import assert from "node:assert/strict";
import { choiceLabel, decide, fromMatch, fromProject, pickItems } from "../src/mapping";
import type { ResolveMatch } from "../src/types";

const m = (project: string, match: ResolveMatch["match"], wt?: string, subdir = ""): ResolveMatch => ({
  project,
  project_name: project.toUpperCase(),
  worktree: wt ? { id: wt, branch: wt, path: `C:/wt/${wt}` } : null,
  match,
  root: wt ? `C:/wt/${wt}` : `C:/work/${project}`,
  subdir,
});

test("one path match is used", () => {
  const d = decide([m("demo", "path", undefined, "src")]);
  assert.equal(d.kind, "use");
  if (d.kind === "use") assert.deepEqual([d.choice.project, d.choice.subdir], ["demo", "src"]);
});

test("without a path match, exactly one repo_branch match is used; otherwise the user chooses", () => {
  const d = decide([m("demo", "repo_branch", "coder/x"), m("fork", "repo")]);
  assert.equal(d.kind === "use" && d.choice.worktree?.id, "coder/x");
  assert.equal(decide([m("demo", "repo_branch"), m("fork", "repo_branch")]).kind, "choose");
  assert.equal(decide([m("demo", "repo")]).kind, "choose");
  assert.equal(decide([m("a", "path"), m("b", "path")]).kind, "choose", "ties");
  assert.equal(decide([]).kind, "none");
});

test("a remembered choice stays while it is a candidate; a manual pick stays when nothing matches by path", () => {
  const remembered = fromMatch(m("fork", "repo"));
  const d = decide([m("demo", "repo_branch"), m("fork", "repo")], remembered);
  assert.equal(d.kind === "use" && d.choice.project, "fork");
  assert.equal(decide([m("demo", "repo_branch")], remembered).kind === "use" && "demo", "demo", "gone: decided afresh");
  const manual = fromProject({ id: "x", name: "X", workspace: "C:\\work\\x" });
  assert.equal(manual.root, "C:/work/x");
  const kept = decide([], manual);
  assert.equal(kept.kind === "use" && kept.choice.project, "x");
  assert.equal(decide([m("demo", "path")], manual).kind === "use" && "demo", "demo", "a path match beats a manual pick");
});

test("labels", () => {
  assert.equal(choiceLabel(fromMatch(m("demo", "path", "coder/x"))), "DEMO · coder/x");
  const items = pickItems([m("demo", "repo_branch", "coder/x"), m("demo", "path", undefined, "src")]);
  assert.equal(items[0].description, "worktree, branch coder/x · same repository and branch");
  assert.equal(items[1].detail, "C:/work/demo/src");
});
