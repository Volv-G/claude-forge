import test from "node:test";
import assert from "node:assert/strict";
import { initialRunState, pickNewer, runReducer, type RunState } from "../src/util/runReducer.ts";
import type { EventEnvelope, Execution, LogEntry, Run, RunSummary } from "../src/api/types/index.ts";

function exec(id: string, extra: Partial<Execution> = {}): Execution {
  return { id, node_id: id, name: id, kind: "task", status: "running", depends_on: [], inputs: null, outputs: null, attempt: 1, max_attempts: 1, ...extra } as Execution;
}

function makeRun(executions: Execution[] = [], extra: Partial<Run> = {}): Run {
  return {
    id: "r1",
    pipeline_name: "p",
    status: "running",
    paused: false,
    created_at: "2026-01-01T00:00:00Z",
    executions: Object.fromEntries(executions.map((e) => [e.id, e])),
    ...extra,
  } as unknown as Run;
}

function log(seq: number, text = `t${seq}`): LogEntry {
  return { seq, ts: "2026-01-01T00:00:00Z", kind: "stdout", text } as LogEntry;
}

const logEvent = (seq: number, executionId: string, entry: LogEntry): EventEnvelope => ({ seq, run_id: "r1", type: "log", execution_id: executionId, entry });

function withRun(run: Run, seq = 0): RunState {
  return runReducer(initialRunState, { type: "snapshot", snapshot: { seq, run } });
}

test("snapshot sets the run and seq, and replaces an earlier one", () => {
  const s1 = withRun(makeRun([exec("a")]), 5);
  assert.equal(s1.seq, 5);
  assert.deepEqual(Object.keys(s1.run!.executions), ["a"]);
  const s2 = runReducer({ ...s1, error: "x" }, { type: "snapshot", snapshot: { seq: 9, run: makeRun([exec("b")]) } });
  assert.equal(s2.seq, 9);
  assert.deepEqual(Object.keys(s2.run!.executions), ["b"]);
  assert.equal(s2.error, null);
});

test("events before a snapshot are ignored", () => {
  const s = runReducer(initialRunState, { type: "event", envelope: logEvent(1, "a", log(1)) });
  assert.equal(s, initialRunState);
});

test("events at or below the applied seq are dropped; a gap is applied", () => {
  const s0 = withRun(makeRun([exec("a")]), 5);
  assert.equal(runReducer(s0, { type: "event", envelope: logEvent(5, "a", log(1)) }), s0);
  assert.equal(runReducer(s0, { type: "event", envelope: logEvent(3, "a", log(1)) }), s0);
  const s1 = runReducer(s0, { type: "event", envelope: logEvent(9, "a", log(9)) });
  assert.equal(s1.seq, 9);
  assert.deepEqual(s1.logs.a.map((e) => e.seq), [9]);
});

test("run and execution events update the run", () => {
  const s0 = withRun(makeRun([exec("a")]), 1);
  const summary: RunSummary = { id: "r1", status: "succeeded", paused: false, ended_at: "e", error: undefined, label: "L" } as unknown as RunSummary;
  const s1 = runReducer(s0, { type: "event", envelope: { seq: 2, run_id: "r1", type: "run", run: summary } });
  assert.equal(s1.run!.status, "succeeded");
  assert.equal(s1.run!.label, "L");
  assert.equal(s1.run!.pipeline_name, "p");
  const s2 = runReducer(s1, { type: "event", envelope: { seq: 3, run_id: "r1", type: "execution", execution: exec("b") } });
  assert.deepEqual(Object.keys(s2.run!.executions).sort(), ["a", "b"]);
});

test("logs: out-of-order and duplicate entries end up sorted and unique", () => {
  let s = withRun(makeRun([exec("a")]), 0);
  let seq = 0;
  for (const n of [3, 1, 2, 2, 5, 4]) s = runReducer(s, { type: "event", envelope: logEvent(++seq, "a", log(n)) });
  assert.deepEqual(s.logs.a.map((e) => e.seq), [1, 2, 3, 4, 5]);
});

test("logs_loaded merges history with live entries and marks the execution loaded", () => {
  let s = withRun(makeRun([exec("a")]), 0);
  s = runReducer(s, { type: "event", envelope: logEvent(1, "a", log(10)) });
  s = runReducer(s, { type: "logs_loaded", executionId: "a", entries: [log(8), log(9), log(10)] });
  assert.deepEqual(s.logs.a.map((e) => e.seq), [8, 9, 10]);
  assert.equal(s.logsLoaded.a, true);
  const same = runReducer(s, { type: "logs_loaded", executionId: "a", entries: [log(9)] });
  assert.equal(same.logs.a, s.logs.a);
});

test("pickNewer keeps a finished local execution over an unfinished fetched one", () => {
  const cur = makeRun([exec("a", { ended_at: "t", status: "succeeded" }), exec("b"), exec("c", { ended_at: "t" })]);
  const fetched = makeRun([exec("a"), exec("b"), exec("c", { ended_at: "t" })]);
  const out = pickNewer(cur, fetched);
  assert.deepEqual(Object.keys(out), ["a"]);
  assert.equal(out.a.status, "succeeded");
});

test("pickNewer keeps executions the fetched run does not know", () => {
  const out = pickNewer(makeRun([exec("a"), exec("new")]), makeRun([exec("a")]));
  assert.deepEqual(Object.keys(out), ["new"]);
});

test("run_refreshed merges via pickNewer, and ignores another run", () => {
  const s0 = withRun(makeRun([exec("a", { ended_at: "t", status: "succeeded" })]), 4);
  const s1 = runReducer(s0, { type: "run_refreshed", run: makeRun([exec("a"), exec("z")], { label: "fresh" }) });
  assert.equal(s1.run!.executions.a.status, "succeeded");
  assert.ok(s1.run!.executions.z);
  assert.equal(s1.run!.label, "fresh");
  assert.equal(s1.seq, 4);
  const other = runReducer(s0, { type: "run_refreshed", run: makeRun([], { id: "other" }) });
  assert.equal(other, s0);
  assert.equal(runReducer(initialRunState, { type: "run_refreshed", run: makeRun() }).run!.id, "r1");
});

test("connection, error and reset", () => {
  const s = withRun(makeRun(), 1);
  assert.equal(runReducer(s, { type: "connection", connected: true }).connected, true);
  const c = runReducer(s, { type: "connection", connected: false });
  assert.equal(c, s);
  assert.equal(runReducer(s, { type: "error", error: "boom" }).error, "boom");
  assert.equal(runReducer(s, { type: "reset" }), initialRunState);
});
