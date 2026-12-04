import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { backCrumb, projectCrumbs } from "../src/util/crumbs.ts";

test("project crumbs link the project and the section", () => {
  const c = projectCrumbs("p 1", "Proj", false, { label: "Runs", href: "#/runs" });
  assert.deepEqual(c, [
    { label: "Proj", href: "#/projects/p%201", title: "Proj" },
    { label: "Runs", href: "#/runs" },
  ]);
});

test("a deleted project is plain muted text; an unknown name falls back to the id", () => {
  assert.deepEqual(projectCrumbs("p", "Gone", true), [{ label: "Gone", muted: true, title: "Project no longer exists" }]);
  assert.equal(projectCrumbs("p", undefined, undefined)[0].label, "p");
});

test("back crumb", () => {
  assert.deepEqual(backCrumb("Runs", "#/runs"), [{ label: "← Runs", href: "#/runs", back: true }]);
});

test("every surface renders the shared SurfaceHeader", () => {
  const files = [
    "pages/RunView.tsx",
    "pages/KnowledgePage.tsx",
    "pages/OverseerPage.tsx",
    "components/PageView.tsx",
    "components/AgentView.tsx",
    "components/chat/ChatPanel.tsx",
    "components/project/ProjectList.tsx",
  ];
  for (const f of files) {
    const src = readFileSync(new URL(`../src/${f}`, import.meta.url), "utf8");
    assert.match(src, /<SurfaceHeader/, f);
  }
});
