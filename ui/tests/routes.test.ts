import test from "node:test";
import assert from "node:assert/strict";
import { chatMsgHref, knowledgeHref, logMsgHref, pageHref, parseRoute, pinsHref, pipelineHref, projectHref, runHref, subPipelineHref } from "../src/util/routes.ts";

const route = (h: string) => parseRoute(h).route;
const section = (h: string) => parseRoute(h).section;

test("overseer is the home route", () => {
  for (const h of ["#/", "#", "", "#/overseer"]) {
    assert.deepEqual(route(h), { kind: "overseer", msg: null });
    assert.equal(section(h), "overseer");
  }
});

test("projects", () => {
  assert.deepEqual(route("#/projects"), { kind: "projects", projectId: null, focusPages: false, focusPins: false, msg: null });
  assert.deepEqual(route("#/projects/my%20proj"), { kind: "projects", projectId: "my proj", focusPages: false, focusPins: false, msg: null });
  assert.deepEqual(route("#/projects/p?section=pages"), { kind: "projects", projectId: "p", focusPages: true, focusPins: false, msg: null });
  assert.equal(section("#/projects/p"), "projects");
  assert.equal(section("#/something-unknown"), "projects");
  assert.deepEqual(route("#/something-unknown"), { kind: "projects", projectId: null, focusPages: false, focusPins: false, msg: null });
});

test("agent and page views", () => {
  assert.deepEqual(route("#/projects/p/agents/coder?place=coder%2Fx"), { kind: "agent", projectId: "p", name: "coder", place: "coder/x" });
  // links from before the rename keep working
  assert.deepEqual(route("#/projects/p/agents/coder?instance=main"), { kind: "agent", projectId: "p", name: "coder", place: "main" });
  assert.deepEqual(route("#/projects/p/agents/%40prime"), { kind: "agent", projectId: "p", name: "@prime", place: null });
  assert.deepEqual(route("#/projects/p/pages/pg%201"), { kind: "page", projectId: "p", pageId: "pg 1" });
});

test("knowledge", () => {
  assert.deepEqual(route("#/knowledge"), { kind: "knowledge", projectId: null, note: null });
  assert.deepEqual(route("#/projects/a%20b/knowledge"), { kind: "knowledge", projectId: "a b", note: null });
  assert.equal(section("#/knowledge"), "knowledge");
  assert.equal(section("#/projects/p/knowledge"), "projects");
});

test("runs", () => {
  assert.deepEqual(route("#/runs"), { kind: "runs" });
  assert.equal(section("#/runs"), "runs");
  assert.deepEqual(route("#/runs/new"), { kind: "newRun", pipeline: null, projectId: null });
  assert.deepEqual(route("#/runs/new?pipeline=x%20y&project=p"), { kind: "newRun", pipeline: "x y", projectId: "p" });
  assert.deepEqual(route("#/runs/r1"), { kind: "run", runId: "r1", focus: null, exec: null, msg: null, review: null });
  assert.deepEqual(route("#/runs/r%201?focus=f&exec=e"), { kind: "run", runId: "r 1", focus: "f", exec: "e", msg: null, review: null });
  assert.equal(section("#/runs/r1"), "runs");
  // "/runs/" has no id: it falls through to the projects page, with the runs tab highlighted.
  assert.deepEqual(route("#/runs/"), { kind: "projects", projectId: null, focusPages: false, focusPins: false, msg: null });
  assert.equal(section("#/runs/"), "runs");
});

test("users", () => {
  assert.deepEqual(route("#/users"), { kind: "users" });
  assert.equal(section("#/users"), "users");
});

test("href builders round-trip through parseRoute", () => {
  assert.equal(projectHref("a b"), "#/projects/a%20b");
  assert.equal(runHref("r/1"), "#/runs/r%2F1");
  assert.equal(pageHref("p", "x y"), "#/projects/p/pages/x%20y");
  assert.equal(knowledgeHref(), "#/knowledge");
  assert.equal(knowledgeHref("a b"), "#/projects/a%20b/knowledge");
  assert.deepEqual(route(projectHref("a b")), { kind: "projects", projectId: "a b", focusPages: false, focusPins: false, msg: null });
  assert.deepEqual(route(runHref("r/1")), { kind: "run", runId: "r/1", focus: null, exec: null, msg: null, review: null });
  assert.deepEqual(route(pageHref("p", "x y")), { kind: "page", projectId: "p", pageId: "x y" });
  assert.deepEqual(route(knowledgeHref("a b")), { kind: "knowledge", projectId: "a b", note: null });
});

test("a deep link whose query arrived percent-encoded still works", () => {
  assert.deepEqual(route("#/projects/demo%3Fmsg%3D42"), { kind: "projects", projectId: "demo", focusPages: false, focusPins: false, msg: 42 });
  assert.deepEqual(route("#/runs/r%2F1%3Fexec%3Da%26msg%3D3"), { kind: "run", runId: "r/1", focus: null, exec: "a", msg: 3, review: null });
  assert.deepEqual(route("#/runs/r%2F1"), { kind: "run", runId: "r/1", focus: null, exec: null, msg: null, review: null });
});

test("the pins section", () => {
  assert.deepEqual(route("#/projects/p?section=pins"), { kind: "projects", projectId: "p", focusPages: false, focusPins: true, msg: null });
  assert.equal(pinsHref("my proj"), "#/projects/my%20proj?section=pins");
});

test("?msg= names a message", () => {
  assert.deepEqual(route("#/projects/p?msg=42"), { kind: "projects", projectId: "p", focusPages: false, focusPins: false, msg: 42 });
  assert.deepEqual(route("#/overseer?msg=7"), { kind: "overseer", msg: 7 });
  assert.deepEqual(route("#/runs/r1?exec=code%233&msg=9"), { kind: "run", runId: "r1", focus: null, exec: "code#3", msg: 9, review: null });
  for (const bad of ["0", "-3", "x", "1.5", ""]) assert.equal((route(`#/projects/p?msg=${bad}`) as { msg: number | null }).msg, null, bad);
  assert.equal(chatMsgHref("my proj", 4), "#/projects/my%20proj?msg=4");
  assert.equal(chatMsgHref("_overseer", 4), "#/overseer?msg=4");
  assert.equal(logMsgHref("r1", "code#3", 5), "#/runs/r1?exec=code%233&msg=5");
  assert.deepEqual(route(chatMsgHref("p", 3)), route("#/projects/p?msg=3"));
});

test("?note= opens a note", () => {
  assert.deepEqual(route("#/projects/p/knowledge?note=n%201"), { kind: "knowledge", projectId: "p", note: "n 1" });
  assert.deepEqual(route("#/knowledge?note=g1"), { kind: "knowledge", projectId: null, note: "g1" });
  assert.equal(knowledgeHref("p", "n 1"), "#/projects/p/knowledge?note=n%201");
  assert.equal(knowledgeHref(null, "g1"), "#/knowledge?note=g1");
  assert.deepEqual(route(knowledgeHref("p", "n 1")), route("#/projects/p/knowledge?note=n%201"));
});

test("pipeline definition pages", () => {
  assert.deepEqual(route("#/projects/p/pipelines/dev-loop"), { kind: "pipeline", projectId: "p", name: "dev-loop", via: [] });
  assert.deepEqual(route("#/projects/my%20proj/pipelines/dev-loop?via=feature"), { kind: "pipeline", projectId: "my proj", name: "dev-loop", via: ["feature"] });
  assert.deepEqual(route("#/projects/p/pipelines/x?via=feature,outer%20one"), { kind: "pipeline", projectId: "p", name: "x", via: ["feature", "outer one"] });
  assert.deepEqual(route("#/pipelines/dev-loop"), { kind: "pipeline", projectId: null, name: "dev-loop", via: [] });
  assert.deepEqual(route("#/pipelines/a%20b?via=f"), { kind: "pipeline", projectId: null, name: "a b", via: ["f"] });
  // An empty trail entry is dropped.
  assert.deepEqual(route("#/pipelines/x?via="), { kind: "pipeline", projectId: null, name: "x", via: [] });
  assert.equal(section("#/projects/p/pipelines/x"), "projects");
  assert.equal(section("#/pipelines/x"), "projects");
});

test("pipeline hrefs round-trip and grow the via trail", () => {
  assert.equal(pipelineHref("p", "dev-loop"), "#/projects/p/pipelines/dev-loop");
  assert.equal(pipelineHref(null, "dev-loop"), "#/pipelines/dev-loop");
  assert.equal(pipelineHref("p", "dev-loop", ["feature"]), "#/projects/p/pipelines/dev-loop?via=feature");
  assert.equal(subPipelineHref("p", [], "feature", "dev-loop"), "#/projects/p/pipelines/dev-loop?via=feature");
  assert.equal(subPipelineHref("p", ["outer"], "feature", "dev-loop"), "#/projects/p/pipelines/dev-loop?via=outer,feature");
  for (const [pid, name, via] of [["a b", "x y", ["o 1", "f"]], [null, "x", []]] as const) {
    assert.deepEqual(route(pipelineHref(pid, name, [...via])), { kind: "pipeline", projectId: pid, name, via: [...via] });
  }
});

test("access grants", () => {
  assert.deepEqual(route("#/grants"), { kind: "grants", audit: false });
  assert.deepEqual(route("#/grants?tab=audit"), { kind: "grants", audit: true });
  assert.equal(section("#/grants"), "grants");
});
