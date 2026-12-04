import test from "node:test";
import assert from "node:assert/strict";
import { knowledgeHref, pageHref, parseRoute, pinsHref, projectHref, runHref } from "../src/util/routes.ts";

const route = (h: string) => parseRoute(h).route;
const section = (h: string) => parseRoute(h).section;

test("overseer is the home route", () => {
  for (const h of ["#/", "#", "", "#/overseer"]) {
    assert.deepEqual(route(h), { kind: "overseer" });
    assert.equal(section(h), "overseer");
  }
});

test("projects", () => {
  assert.deepEqual(route("#/projects"), { kind: "projects", projectId: null, focusPages: false, focusPins: false });
  assert.deepEqual(route("#/projects/my%20proj"), { kind: "projects", projectId: "my proj", focusPages: false, focusPins: false });
  assert.deepEqual(route("#/projects/p?section=pages"), { kind: "projects", projectId: "p", focusPages: true, focusPins: false });
  assert.equal(section("#/projects/p"), "projects");
  assert.equal(section("#/something-unknown"), "projects");
  assert.deepEqual(route("#/something-unknown"), { kind: "projects", projectId: null, focusPages: false, focusPins: false });
});

test("agent and page views", () => {
  assert.deepEqual(route("#/projects/p/agents/coder?instance=coder%2Fx"), { kind: "agent", projectId: "p", name: "coder", instance: "coder/x" });
  assert.deepEqual(route("#/projects/p/agents/%40prime"), { kind: "agent", projectId: "p", name: "@prime", instance: null });
  assert.deepEqual(route("#/projects/p/pages/pg%201"), { kind: "page", projectId: "p", pageId: "pg 1" });
});

test("knowledge", () => {
  assert.deepEqual(route("#/knowledge"), { kind: "knowledge", projectId: null });
  assert.deepEqual(route("#/projects/a%20b/knowledge"), { kind: "knowledge", projectId: "a b" });
  assert.equal(section("#/knowledge"), "knowledge");
  assert.equal(section("#/projects/p/knowledge"), "projects");
});

test("runs", () => {
  assert.deepEqual(route("#/runs"), { kind: "runs" });
  assert.equal(section("#/runs"), "runs");
  assert.deepEqual(route("#/runs/new"), { kind: "newRun", pipeline: null, projectId: null });
  assert.deepEqual(route("#/runs/new?pipeline=x%20y&project=p"), { kind: "newRun", pipeline: "x y", projectId: "p" });
  assert.deepEqual(route("#/runs/r1"), { kind: "run", runId: "r1", focus: null, exec: null });
  assert.deepEqual(route("#/runs/r%201?focus=f&exec=e"), { kind: "run", runId: "r 1", focus: "f", exec: "e" });
  assert.equal(section("#/runs/r1"), "runs");
  // "/runs/" has no id: it falls through to the projects page, with the runs tab highlighted.
  assert.deepEqual(route("#/runs/"), { kind: "projects", projectId: null, focusPages: false, focusPins: false });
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
  assert.deepEqual(route(projectHref("a b")), { kind: "projects", projectId: "a b", focusPages: false, focusPins: false });
  assert.deepEqual(route(runHref("r/1")), { kind: "run", runId: "r/1", focus: null, exec: null });
  assert.deepEqual(route(pageHref("p", "x y")), { kind: "page", projectId: "p", pageId: "x y" });
  assert.deepEqual(route(knowledgeHref("a b")), { kind: "knowledge", projectId: "a b" });
});

test("the pins section", () => {
  assert.deepEqual(route("#/projects/p?section=pins"), { kind: "projects", projectId: "p", focusPages: false, focusPins: true });
  assert.equal(pinsHref("my proj"), "#/projects/my%20proj?section=pins");
});
