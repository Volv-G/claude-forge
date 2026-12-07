import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { projectListSections } from "../src/util/projectList.ts";
import type { ProjectSummary } from "../src/api/types/index.ts";

const SHARED = "C:/work/shared";

function project(id: string, workspace: string, extra: Partial<ProjectSummary> = {}): ProjectSummary {
  return {
    id,
    name: id,
    workspace,
    created_at: "2026-01-01T00:00:00Z",
    worker_count: 0,
    pipeline_count: 0,
    run_count: 0,
    active_runs: 0,
    prime_busy: false,
    ...extra,
  };
}

// Seven projects as the server lists them (oldest first); four share one workspace folder.
const seven = [
  project("alpha", "C:/work/alpha"),
  project("api-server", SHARED),
  project("beta", "C:/work/beta"),
  project("docs-site", SHARED),
  project("media-tools", SHARED),
  project("gamma", "C:/work/gamma"),
  project("demo-app", SHARED),
];

test("every project is a row of its own, even when several share one workspace", () => {
  const { active, archived } = projectListSections(seven);
  assert.deepEqual(
    active?.map((p) => p.id),
    seven.map((p) => p.id),
  );
  assert.deepEqual(archived, []);
  const shared = active!.filter((p) => p.workspace === SHARED).map((p) => p.id);
  assert.deepEqual(shared, ["api-server", "docs-site", "media-tools", "demo-app"]);
});

test("archived projects go to their own section; paused ones stay active", () => {
  const list = [...seven, project("old", SHARED, { archived_at: "2026-02-01T00:00:00Z" }), project("held", SHARED, { paused_at: "2026-02-01T00:00:00Z" })];
  const { active, archived } = projectListSections(list);
  assert.equal(active?.length, 8);
  assert.ok(active!.some((p) => p.id === "held"));
  assert.deepEqual(
    archived.map((p) => p.id),
    ["old"],
  );
});

test("a project created after the page loaded shows up in the reloaded list", () => {
  const first = projectListSections(seven.slice(0, 6));
  assert.ok(!first.active!.some((p) => p.id === "demo-app"));
  const reloaded = projectListSections(seven);
  assert.equal(reloaded.active!.at(-1)?.id, "demo-app", "the newest project is the last row");
});

test("not loaded yet: no rows", () => {
  assert.deepEqual(projectListSections(null), { active: null, archived: [] });
});

// The panel layout: the list was capped (max-height: 34%, its own scroll area), which hid the newest projects
// (the last rows) below its fold whenever a project was open. The list must show every row; the panel scrolls.
test("the projects list is not clipped; the panel scrolls instead", () => {
  const css = readFileSync(new URL("../src/chat.css", import.meta.url), "utf8");
  const rule = (sel: string) => css.match(new RegExp(`(^|\\n)${sel.replace(".", "\\.")}\\s*\\{[^}]*\\}`))?.[0] ?? "";
  const list = rule(".pp-list");
  assert.ok(list, ".pp-list rule exists");
  assert.doesNotMatch(list, /max-height|overflow/);
  const detail = rule(".pp-detail");
  assert.ok(detail, ".pp-detail rule exists");
  assert.doesNotMatch(detail, /min-height:\s*0/, "the details must not shrink under the list");
  assert.match(rule(".projects-panel"), /overflow:\s*auto/);
});
