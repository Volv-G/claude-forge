import test from "node:test";
import assert from "node:assert/strict";
import { projectState } from "../src/util/projectState.ts";

const turn = (status: string, extra: object = {}) => ({ status, ...extra }) as never;

test("the reported case: last turn done + 3 runs running shows working", () => {
  const s = projectState({ lastTurn: turn("done"), activeRuns: 3 });
  assert.equal(s?.kind, "working");
  // The count is shown by the separate "N running" chip, so the badge doesn't repeat it.
  assert.equal(s?.label, "working");
});

test("waiting for you beats everything", () => {
  assert.equal(projectState({ openQuestions: 1, paused: true, activeRuns: 2, lastTurn: turn("done") })?.kind, "waiting");
  assert.equal(projectState({ lastTurn: turn("waiting_for_human"), activeRuns: 2 })?.label, "waiting for you");
});

test("paused beats working, blocked and failed", () => {
  assert.equal(projectState({ paused: true, activeRuns: 2, lastTurn: turn("blocked"), lastRunStatus: "failed" })?.kind, "paused");
});

test("any run, worker or Prime turn is working", () => {
  assert.equal(projectState({ lastTurn: turn("blocked"), busyWorkers: 1 })?.label, "working");
  assert.equal(projectState({ lastTurn: turn("done"), primeBusy: true })?.kind, "working");
  assert.equal(projectState({ lastTurn: turn("waiting_for_run"), activeRuns: 1 })?.kind, "working");
  assert.equal(projectState({ lastTurn: turn("running") })?.kind, "working");
});

test("blocked when nothing is active", () => {
  assert.equal(projectState({ lastTurn: turn("blocked", { reason: "no access" }), lastRunStatus: "failed" })?.kind, "blocked");
});

test("failed when the latest run failed and nothing is active or waiting", () => {
  assert.equal(projectState({ lastTurn: turn("done"), lastRunStatus: "failed" })?.kind, "failed");
  assert.equal(projectState({ lastTurn: turn("done"), lastRunStatus: "succeeded" })?.kind, "turn");
});

test("done / waiting for run only when nothing runs and nothing waits", () => {
  assert.equal(projectState({ lastTurn: turn("done"), activeRuns: 0, openQuestions: 0 })?.label, "done");
  assert.equal(projectState({ lastTurn: turn("waiting_for_run"), activeRuns: 0 })?.label, "waiting for run");
  assert.equal(projectState({}), null);
});

test("a failed run is superseded by a Prime turn that ended after it", () => {
  const t = turn("done", { ended_at: "2026-01-02T00:00:00Z" });
  assert.equal(projectState({ lastTurn: t, lastRunStatus: "failed", lastRunAt: "2026-01-01T00:00:00Z" })?.kind, "turn");
  assert.equal(projectState({ lastTurn: t, lastRunStatus: "failed", lastRunAt: "2026-01-03T00:00:00Z" })?.kind, "failed");
});
