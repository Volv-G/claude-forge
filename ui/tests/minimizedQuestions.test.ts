import test from "node:test";
import assert from "node:assert/strict";
import { isMinimized, minimize, parseMinimized, pruneMinimized, restore, MINIMIZED_MAX_AGE_MS } from "../src/util/minimizedQuestions.ts";
import type { Question } from "../src/api/types/index.ts";

const q = (id: string, over: Partial<Question> = {}): Question =>
  ({ id, project: "p", status: "open", asker: { kind: "prime" }, ...over }) as Question;

test("minimize and restore", () => {
  const a = q("Q1");
  let s = minimize({}, [a], 100);
  assert.equal(isMinimized(s, a), true);
  assert.equal(isMinimized(s, q("Q2")), false, "a new question pops up");
  assert.equal(isMinimized(s, q("Q1", { project: "other" })), false, "ids are scoped");
  s = restore(s, [a]);
  assert.equal(isMinimized(s, a), false);
});

test("an escalated question pops up again", () => {
  const s = minimize({}, [q("Q1", { triage: undefined })]);
  assert.equal(isMinimized(s, q("Q1", { triage: "escalated" })), false);
});

test("run questions are scoped by run", () => {
  const a = q("Q1", { project: undefined, asker: { kind: "agent", run_id: "r1" } });
  const s = minimize({}, [a]);
  assert.equal(isMinimized(s, a), true);
  assert.equal(isMinimized(s, q("Q1", { project: undefined, asker: { kind: "agent", run_id: "r2" } })), false);
});

test("prune drops closed questions of known scopes, keeps other scopes", () => {
  const now = 1000;
  const s = minimize({}, [q("Q1"), q("Q2"), q("Q1", { project: "other" })], now);
  const pruned = pruneMinimized(s, [q("Q1"), q("Q2", { status: "answered" })], now);
  assert.deepEqual(Object.keys(pruned).sort(), ["other/Q1", "p/Q1"]);
});

test("prune drops very old entries", () => {
  const s = minimize({}, [q("Q1")], 0);
  assert.deepEqual(pruneMinimized(s, [], MINIMIZED_MAX_AGE_MS + 1), {});
  assert.equal(Object.keys(pruneMinimized(s, [], 10)).length, 1);
});

test("parse tolerates garbage", () => {
  assert.deepEqual(parseMinimized(null), {});
  assert.deepEqual(parseMinimized("nope"), {});
  assert.deepEqual(parseMinimized("[1]"), {});
  assert.deepEqual(parseMinimized('{"a":{"sig":"","at":1},"b":3}'), { a: { sig: "", at: 1 } });
});
