import test from "node:test";
import assert from "node:assert/strict";
import type { LibraryEntry } from "../src/api/types/library.ts";
import { comparisonText, entryActions, entryMarkers, filterEntries, ownerText, scopeBadge, sharedTag, sourceText, toolchainSourceText } from "../src/util/library.ts";
import { libraryHref, parseRoute } from "../src/util/routes.ts";

function entry(p: Partial<LibraryEntry> & Pick<LibraryEntry, "name" | "scope">): LibraryEntry {
  const canonical = p.canonical ?? (p.scope === "shared" ? `shared/${p.name}@${p.version ?? 1}` : `${p.scope}/${p.name}`);
  return { file: "", inputs: [], diagnostics: [], problems: [], kind: "pipeline", effective: true, ...p, canonical };
}

// dev-loop: a project copy shadowing shared v3 (pinned v2 in this project? no: latest) and the built-in.
const ALL: LibraryEntry[] = [
  entry({ name: "dev-loop", scope: "project", compared_to_builtin: { status: "defaults_only", inputs: ["test_command"] } }),
  entry({ name: "dev-loop", scope: "shared", version: 3, latest: 3, owner: "forge", effective: false, shadowed_by: "project" }),
  entry({ name: "dev-loop", scope: "builtin", effective: false, shadowed_by: "project" }),
  entry({ name: "review", scope: "shared", version: 2, latest: 4, pinned: 2, owner: { project: "alpha" }, description: "Second opinion" }),
  entry({ name: "run-tests", scope: "library", kind: "component" }),
  entry({ name: "feature", scope: "builtin" }),
];

test("scope badges, shared tags and owners", () => {
  assert.deepEqual(scopeBadge(ALL[0]), { label: "project", tone: "project" });
  assert.deepEqual(scopeBadge(ALL[1]), { label: "shared v3", tone: "shared" });
  assert.equal(scopeBadge(ALL[2]).label, "built-in");
  assert.equal(sharedTag(ALL[1]), "latest");
  assert.equal(sharedTag(ALL[3]), "pinned v2");
  assert.equal(sharedTag(ALL[0]), null);
  assert.equal(ownerText("forge"), "forge");
  assert.equal(ownerText({ project: "alpha" }), "project alpha");
  assert.equal(ownerText(undefined), "");
});

test("markers: effective, shadowed by, shadows", () => {
  assert.deepEqual(entryMarkers(ALL[0], ALL), ["effective", "shadows shared/built-in"]);
  assert.deepEqual(entryMarkers(ALL[1], ALL), ["shadowed by project"]);
  assert.deepEqual(entryMarkers(ALL[5], ALL), ["effective"]);
  assert.equal(comparisonText({ status: "same" }), "same as built-in");
  assert.equal(comparisonText(ALL[0].compared_to_builtin), "only input defaults differ");
  assert.equal(comparisonText({ status: "modified" }), "modified");
  assert.equal(comparisonText(undefined), null);
});

test("filters by scope, kind and text", () => {
  const names = (f: Parameters<typeof filterEntries>[1]) => filterEntries(ALL, f).map((e) => e.canonical);
  assert.deepEqual(names({ scope: "shared", kind: "all", text: "" }), ["shared/dev-loop@3", "shared/review@2"]);
  assert.deepEqual(names({ scope: "all", kind: "component", text: "" }), ["library/run-tests"]);
  assert.deepEqual(names({ scope: "all", kind: "all", text: "opinion" }), ["shared/review@2"]);
  assert.equal(filterEntries(ALL, { scope: "all", kind: "all", text: "  " }).length, ALL.length);
});

test("actions are role-gated and need a project's view for writes", () => {
  const admin = { admin: true, projectId: "alpha" };
  assert.deepEqual(entryActions(ALL[0], ALL, admin), ["publish", "diff_builtin"]);
  assert.deepEqual(entryActions(ALL[1], ALL, admin), ["copy", "diff_builtin", "versions", "pin"]);
  assert.deepEqual(entryActions(ALL[3], ALL, admin), ["copy", "versions", "follow_latest"]);
  assert.deepEqual(entryActions(ALL[2], ALL, admin), ["copy"]);
  // A component is never published or copied from here.
  assert.deepEqual(entryActions(ALL[4], ALL, admin), []);
  // Viewers and operators only read: diffs and versions.
  const viewer = { admin: false, projectId: "alpha" };
  assert.deepEqual(entryActions(ALL[0], ALL, viewer), ["diff_builtin"]);
  assert.deepEqual(entryActions(ALL[1], ALL, viewer), ["diff_builtin", "versions"]);
  // Without a project's view nothing can be copied or pinned.
  assert.deepEqual(entryActions(ALL[1], ALL, { admin: true, projectId: null }), ["diff_builtin", "versions"]);
});

test("run sources", () => {
  assert.equal(sourceText("shared/dev-loop@3"), "shared v3");
  assert.equal(sourceText("project/dev-loop"), "project copy");
  assert.equal(sourceText("builtin/dev-loop"), "built-in");
  assert.equal(sourceText("library/x"), "library");
  assert.equal(sourceText(undefined), null);
  assert.equal(sourceText("dev-loop"), null);
});

test("library route", () => {
  assert.equal(libraryHref(), "#/library");
  assert.equal(libraryHref("alpha", "dev-loop"), "#/library?project=alpha&name=dev-loop");
  const r = parseRoute("#/library?project=alpha&name=dev-loop");
  assert.equal(r.section, "library");
  assert.deepEqual(r.route, { kind: "library", projectId: "alpha", name: "dev-loop" });
  assert.deepEqual(parseRoute("#/library").route, { kind: "library", projectId: null, name: null });
});

test("toolchain source badges", () => {
  assert.equal(toolchainSourceText({ source: "setting" }, "cargo"), "setting");
  assert.equal(toolchainSourceText({ source: "detected" }, "cargo"), "detected · cargo");
  assert.equal(toolchainSourceText({ source: "detected" }, null), "detected");
  assert.equal(toolchainSourceText({ source: "none" }, "go"), "none");
});

test("a shared name without versions only offers its version list", () => {
  const gone: LibraryEntry = entry({ name: "gone", scope: "shared", canonical: "shared/gone", version: undefined, effective: false, owner: "forge" });
  assert.deepEqual(entryActions(gone, [...ALL, gone], { admin: true, projectId: "alpha" }), ["versions"]);
  assert.equal(scopeBadge(gone).label, "shared");
});
