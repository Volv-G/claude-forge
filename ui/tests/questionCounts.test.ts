import test from "node:test";
import assert from "node:assert/strict";
import { questionChipLabel, questionCountsByProject, withLiveQuestionCount } from "../src/util/questionCounts.ts";
import type { ProjectSummary, Question } from "../src/api/types/index.ts";

const q = (id: string, project: string, status: Question["status"] = "open", triage?: Question["triage"]) => ({ id, project, status, triage }) as Question;

test("only open questions the user should answer count, per project", () => {
  const counts = questionCountsByProject([
    q("Q1", "a"),
    q("Q2", "a"),
    q("Q3", "a", "answered"),
    q("Q4", "a", "dismissed"),
    q("Q5", "a", "cancelled"),
    q("Q6", "b"),
    q("Q7", "b", "open", "overseer"),
    q("Q8", "b", "open", "escalated"),
    q("Q9", "c", "open", "overseer"),
  ]);
  assert.deepEqual(counts, { a: 2, b: 2 });
});

test("the chip label is singular and plural", () => {
  assert.equal(questionChipLabel(1), "1 question");
  assert.equal(questionChipLabel(2), "2 questions");
});

test("the live stream overrides the count of its project only", () => {
  const p = (id: string, n?: number) => ({ id, name: id, open_questions: n }) as ProjectSummary;
  const list = [p("a", 3), p("b", 1)];
  const out = withLiveQuestionCount(list, "a", [q("Q1", "a"), q("Q2", "a", "answered"), q("Q3", "a", "open", "overseer")])!;
  assert.deepEqual(out.map((x) => x.open_questions), [1, 1]);
  assert.equal(out[1], list[1]);
  assert.equal(withLiveQuestionCount(list, null, []), list);
  assert.equal(withLiveQuestionCount(list, "a", null), list);
  assert.equal(withLiveQuestionCount(null, "a", []), null);
  // questions without a project field belong to the live project
  assert.equal(withLiveQuestionCount(list, "a", [{ id: "Q1", status: "open" } as Question])![0].open_questions, 1);
});

test("a show-questions request is honoured once and expires when nobody takes it", async () => {
  const { requestShowQuestions, takeShowQuestions } = await import("../src/util/questionCounts.ts");
  (globalThis as { window?: unknown }).window = { dispatchEvent: () => true };
  requestShowQuestions("a");
  assert.equal(takeShowQuestions((p) => p === "b"), null);
  assert.equal(takeShowQuestions((p) => p === "a"), "a");
  assert.equal(takeShowQuestions(() => true), null);
  const realNow = Date.now;
  try {
    requestShowQuestions("a");
    Date.now = () => realNow() + 60_000;
    assert.equal(takeShowQuestions(() => true), null);
  } finally {
    Date.now = realNow;
  }
});
