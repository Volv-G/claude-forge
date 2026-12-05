import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { backCrumb, pipelineCrumbs, projectCrumbs } from "../src/util/crumbs.ts";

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
    "pages/PipelinePage.tsx",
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

test("pipeline crumbs: Project › Pipelines › the via trail, each linking back with its own trail", () => {
  assert.deepEqual(pipelineCrumbs("p", "Proj", false, []), [
    { label: "Proj", href: "#/projects/p", title: "Proj" },
    { label: "Pipelines", href: "#/projects/p" },
  ]);
  assert.deepEqual(pipelineCrumbs("p", "Proj", false, ["feature", "mid"]).slice(2), [
    { label: "feature", href: "#/projects/p/pipelines/feature" },
    { label: "mid", href: "#/projects/p/pipelines/mid?via=feature" },
  ]);
  assert.deepEqual(pipelineCrumbs(null, undefined, undefined, ["feature"]), [
    { label: "Pipelines" },
    { label: "feature", href: "#/pipelines/feature" },
  ]);
});
