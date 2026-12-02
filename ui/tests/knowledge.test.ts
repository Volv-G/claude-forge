import test from "node:test";
import assert from "node:assert/strict";
import { ageText, authorText, feedbackText, listQuery, DEFAULT_FILTERS, modelLine, noteBase, parseTags, refsText, snippetParts } from "../src/util/knowledge.ts";

test("list queries only carry what differs from the defaults", () => {
  assert.equal(listQuery(DEFAULT_FILTERS, false), "");
  assert.equal(listQuery({ q: " merge ", tags: "Ops, git", status: "pending_approval", scope: "both", staleOnly: true, rareOnly: true }, false), "?q=merge&tags=ops%2Cgit&status=pending_approval&scope=both&stale=true&rare=true");
  assert.equal(listQuery({ ...DEFAULT_FILTERS, scope: "both" }, true), "");
  assert.deepEqual(parseTags(" A  b,,C "), ["a", "b", "c"]);
});

test("feedback counters are shown only when someone rated the note", () => {
  assert.equal(feedbackText({ used: 0, irrelevant: 0, wrong: 0 }), "");
  assert.equal(feedbackText({}), "");
  assert.equal(feedbackText({ used: 3, irrelevant: 1, wrong: 0 }), "used 3× · irrelevant 1×");
  assert.equal(feedbackText({ used: 0, irrelevant: 0, wrong: 2 }), "wrong 2×");
});

test("snippets split at highlight markers", () => {
  assert.deepEqual(snippetParts("a ⟦b⟧ c ⟦d⟧"), [
    { text: "a ", hit: false },
    { text: "b", hit: true },
    { text: " c ", hit: false },
    { text: "d", hit: true },
  ]);
  assert.deepEqual(snippetParts("plain"), [{ text: "plain", hit: false }]);
  assert.deepEqual(snippetParts("open ⟦never closed"), [
    { text: "open ", hit: false },
    { text: "never closed", hit: false },
  ]);
  assert.deepEqual(snippetParts(""), []);
});

test("provenance and freshness texts", () => {
  assert.equal(ageText(0), "today");
  assert.equal(ageText(1), "1 day old");
  assert.equal(ageText(10), "10 days old");
  assert.equal(ageText(120), "4 months old");
  assert.equal(authorText({ author: { kind: "agent", name: "agent", worker: "investigator", worktree: "coder/x" } }), "investigator@coder/x");
  assert.equal(authorText({ author: { kind: "user", name: "vlad" } }), "vlad");
  assert.equal(refsText({ files: ["a.rs", "b.rs", "c.rs", "d.rs"], commit: "0123456789abcdef" }), "a.rs, b.rs, c.rs +1 @ 01234567");
  assert.equal(refsText({ files: [] }), "");
});

test("model status line and note URLs", () => {
  assert.match(modelLine({ model: { state: "unavailable", error: "offline\nmore", search: "full-text only" }, global: null, projects: [] }), /unavailable \(offline\)/);
  assert.match(modelLine({ model: { state: "ready", name: "m", search: "hybrid" }, global: null, projects: [] }), /hybrid search \(m\)/);
  assert.equal(modelLine(null), "");
  assert.equal(noteBase("my proj", "project"), "api/projects/my%20proj/knowledge");
  assert.equal(noteBase("p", "global"), "api/knowledge/global");
  assert.equal(noteBase(null, "project"), "api/knowledge/global");
});
