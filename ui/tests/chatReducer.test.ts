import test from "node:test";
import assert from "node:assert/strict";
import { addEntry, chatInitial, chatReducer, type ChatState } from "../src/util/chatReducer.ts";
import { projectTarget } from "../src/util/chatTarget.ts";
import type { ChatSnapshot, ChatStatus, LogEntry, Question, RunSummary } from "../src/api/types/index.ts";

const entry = (seq: number, text = `m${seq}`): LogEntry => ({ seq, ts: "2026-01-01T00:00:00Z", kind: "agent_text", text }) as LogEntry;
const status = (busy: boolean) => ({ busy, queued: 0 }) as unknown as ChatStatus;
const run = (id: string, st = "running") => ({ id, status: st }) as unknown as RunSummary;
const question = (id: string, text = "q") => ({ id, text }) as unknown as Question;

function snapshot(partial: Partial<ChatSnapshot> = {}): ChatSnapshot {
  return { seq: 0, entries: [], status: status(false), runs: [], ...partial };
}

test("addEntry appends in order, drops duplicates and sorts late arrivals", () => {
  const a = [entry(1), entry(2)];
  assert.deepEqual(addEntry(a, entry(3)).map((e) => e.seq), [1, 2, 3]);
  assert.equal(addEntry(a, entry(2)), a);
  assert.deepEqual(addEntry([entry(1), entry(5)], entry(3)).map((e) => e.seq), [1, 3, 5]);
  assert.deepEqual(addEntry([], entry(1)).map((e) => e.seq), [1]);
});

test("snapshot sorts entries, indexes runs, and marks loaded", () => {
  const s = chatReducer(chatInitial, {
    type: "snapshot",
    snapshot: snapshot({ entries: [entry(3), entry(1), entry(2)], runs: [run("r1"), run("r2")], questions: [question("q1")], status: status(true) }),
  });
  assert.deepEqual(s.entries.map((e) => e.seq), [1, 2, 3]);
  assert.deepEqual(Object.keys(s.runs), ["r1", "r2"]);
  assert.equal(s.questions.length, 1);
  assert.equal(s.status!.busy, true);
  assert.equal(s.loaded, true);
});

test("a reconnect snapshot replaces entries, runs and questions", () => {
  const s0: ChatState = { ...chatInitial, entries: [entry(1), entry(2)], runs: { old: run("old") }, questions: [question("old")], loaded: true, connected: true };
  const s1 = chatReducer(s0, { type: "snapshot", snapshot: snapshot({ entries: [entry(2), entry(3)] }) });
  assert.deepEqual(s1.entries.map((e) => e.seq), [2, 3]);
  assert.deepEqual(s1.runs, {});
  assert.deepEqual(s1.questions, []);
  assert.equal(s1.connected, true);
});

test("entry, status and run events", () => {
  let s = chatReducer(chatInitial, { type: "snapshot", snapshot: snapshot({ entries: [entry(1)] }) });
  s = chatReducer(s, { type: "event", event: { type: "entry", entry: entry(2) } });
  s = chatReducer(s, { type: "event", event: { type: "entry", entry: entry(2, "dup") } });
  assert.deepEqual(s.entries.map((e) => e.seq), [1, 2]);
  s = chatReducer(s, { type: "event", event: { type: "status", status: status(true) } });
  assert.equal(s.status!.busy, true);
  s = chatReducer(s, { type: "event", event: { type: "run", run: run("r1") } });
  s = chatReducer(s, { type: "event", event: { type: "run", run: run("r1", "succeeded") } });
  assert.equal(s.runs.r1.status, "succeeded");
});

test("a question event adds a new question and replaces a known one", () => {
  let s = chatReducer(chatInitial, { type: "event", event: { type: "question", question: question("a", "one") } });
  s = chatReducer(s, { type: "event", event: { type: "question", question: question("b") } });
  s = chatReducer(s, { type: "event", event: { type: "question", question: question("a", "updated") } });
  assert.deepEqual(s.questions.map((q) => q.id), ["a", "b"]);
  assert.equal((s.questions[0] as unknown as { text: string }).text, "updated");
});

test("events that carry no chat state leave it untouched", () => {
  const s = chatReducer(chatInitial, { type: "snapshot", snapshot: snapshot() });
  assert.equal(chatReducer(s, { type: "event", event: { type: "project", reason: "workers" } }), s);
});

test("connection and reset", () => {
  const s = chatReducer(chatInitial, { type: "connection", connected: true });
  assert.equal(s.connected, true);
  assert.equal(chatReducer(s, { type: "connection", connected: true }), s);
  assert.equal(chatReducer(s, { type: "reset" }), chatInitial);
});

test("projectTarget maps a project", () => {
  const t = projectTarget({ id: "p", name: "P", status: "focused", archived_at: "x", paused_at: undefined });
  assert.deepEqual(t, { id: "p", name: "P", kind: "project", archived: true, paused: false, who: "Prime", statusLine: "focused", busyWorkers: 0 });
  assert.equal(projectTarget({ id: "p", name: "P" }).archived, false);
  const w = { instances: { a: { busy: true }, b: { busy: false } } } as never;
  assert.equal(projectTarget({ id: "p", name: "P", workers: { x: w } }).busyWorkers, 1);
});
