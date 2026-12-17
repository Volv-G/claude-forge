import test from "node:test";
import assert from "node:assert/strict";
import { activityLabel, primeDot, primeLabel, questionSummary, overseerReducer, sortCards, spendLine, upsertCard, upsertQuestion, userQuestions } from "../src/util/overseer.ts";
import type { OverseerCard, Question } from "../src/api/types/index.ts";

const card = (id: string, over: Partial<OverseerCard> = {}): OverseerCard => ({
  id,
  name: id,
  workspace: "C:/w",
  archived: false,
  paused: false,
  prime: { state: "idle", busy: false, queued: 0, can_edit: true },
  active_runs: 0,
  open_questions: 0,
  escalated_questions: 0,
  triage_questions: 0,
  roles: 0,
  spend: { today: 0, week: 0, total: 0 },
  ...over,
});

const question = (id: string, over: Partial<Question> = {}): Question => ({
  id,
  project: "demo",
  asker: { kind: "prime" },
  question: "?",
  options: [],
  multiple: false,
  allow_free_text: true,
  wait: false,
  status: "open",
  created_at: "2026-12-01T10:00:00Z",
  ...over,
});

test("cards: newest activity first, archived last, upsert and remove", () => {
  const cards = [
    card("old", { last_activity: "2026-12-01T08:00:00Z" }),
    card("arch", { archived: true, last_activity: "2026-12-01T12:00:00Z" }),
    card("new", { last_activity: "2026-12-01T11:00:00Z" }),
    card("none"),
  ];
  assert.deepEqual(sortCards(cards).map((c) => c.id), ["new", "old", "none", "arch"]);
  assert.deepEqual(upsertCard(cards, "old", card("old", { paused: true })).find((c) => c.id === "old")?.paused, true);
  assert.equal(upsertCard(cards, "old", null).length, 3);
  assert.equal(upsertCard(cards, "fresh", card("fresh")).length, 5);
});

test("prime dot and label: archived, paused, queued, failed", () => {
  assert.equal(primeDot(card("a")), "idle");
  assert.equal(primeDot(card("a", { prime: { state: "working", busy: true, queued: 0, can_edit: true } })), "working");
  assert.equal(primeDot(card("a", { paused: true })), "paused");
  // Prime idle but runs or workers active: working, not green.
  assert.equal(primeDot(card("a", { active_runs: 2 })), "working");
  assert.equal(primeDot(card("a", { busy_workers: 1 })), "working");
  assert.equal(primeLabel(card("a", { active_runs: 2 })), "Prime idle, working: 2 run(s)");
  assert.equal(primeDot(card("a", { paused: true, active_runs: 2 })), "paused");
  assert.equal(primeDot(card("a", { archived: true, paused: true })), "off");
  assert.equal(primeDot(card("a", { prime: { state: "idle", busy: false, queued: 0, can_edit: true, last_error: "boom" } })), "error");
  assert.equal(primeLabel(card("a", { paused: true, prime: { state: "queued", busy: false, queued: 2, can_edit: true } })), "paused, 2 message(s) queued");
  assert.equal(primeLabel(card("a", { prime: { state: "queued", busy: false, queued: 1, can_edit: true } })), "1 message(s) queued");
});

test("question summary separates open, escalated and with-the-overseer", () => {
  assert.equal(questionSummary({ open_questions: 0, escalated_questions: 0, triage_questions: 0 }), "");
  assert.equal(questionSummary({ open_questions: 3, escalated_questions: 1, triage_questions: 0 }), "2 open · 1 escalated");
  assert.equal(questionSummary({ open_questions: 1, escalated_questions: 1, triage_questions: 2 }), "1 escalated · 2 with the overseer");
});

test("spend and activity labels are informational text", () => {
  assert.equal(spendLine({ today: 0.123, week: 1.4, total: 9.8 }), "$0.12 today · $1.40 week · $9.80 total");
  assert.equal(spendLine({ today: 0, week: 0, total: 0 }), "$0 today · $0 week · $0 total");
  assert.equal(activityLabel({}), "no activity yet");
  const now = Date.parse("2026-12-01T12:00:00Z");
  assert.equal(activityLabel({ last_activity: "2026-12-01T11:55:00Z" }, now), "5m ago");
});

test("questions the overseer still decides on are hidden from the user", () => {
  const qs = [
    question("Q1"),
    question("Q2", { triage: "overseer" }),
    question("Q3", { triage: "escalated", escalation_note: "pricing" }),
    question("Q4", { status: "answered" }),
  ];
  assert.deepEqual(userQuestions(qs).map((q) => q.id), ["Q1", "Q3"]);
  // same id in two projects stays two questions; an update replaces in place
  const both = upsertQuestion(upsertQuestion([], question("Q1", { project: "a" })), question("Q1", { project: "b" }));
  assert.equal(both.length, 2);
  assert.equal(upsertQuestion(both, question("Q1", { project: "a", status: "answered" }))[0].status, "answered");
});

test("overseer stream state: snapshot, chat events, card updates, questions", () => {
  let s = overseerReducer(
    { entries: [], status: null, runs: {}, questions: [], connected: false, loaded: false, cards: [], available: true },
    {
      type: "snapshot",
      snapshot: {
        seq: 1,
        entries: [{ seq: 1, ts: "2026-12-01T10:00:00Z", kind: "agent_text", text: "hi" }],
        status: { busy: false, queued: 0, total_cost_usd: 0 },
        projects: [card("a"), card("b", { last_activity: "2026-12-01T10:00:00Z" })],
        questions: [],
        available: true,
      },
    },
  );
  assert.equal(s.loaded, true);
  assert.deepEqual(s.cards.map((c) => c.id), ["b", "a"]);
  s = overseerReducer(s, { type: "chat", event: { type: "entry", entry: { seq: 2, ts: "2026-12-01T10:01:00Z", kind: "agent_text", text: "more" } } });
  s = overseerReducer(s, { type: "chat", event: { type: "entry", entry: { seq: 2, ts: "2026-12-01T10:01:00Z", kind: "agent_text", text: "more" } } });
  assert.equal(s.entries.length, 2, "duplicates are dropped");
  s = overseerReducer(s, { type: "project", id: "a", card: card("a", { paused: true, last_activity: "2026-12-01T11:00:00Z" }) });
  assert.deepEqual(s.cards.map((c) => [c.id, c.paused]), [["a", true], ["b", false]]);
  s = overseerReducer(s, { type: "project", id: "b", card: null });
  assert.equal(s.cards.length, 1);
  s = overseerReducer(s, { type: "question", question: question("Q1") });
  s = overseerReducer(s, { type: "chat", event: { type: "question", question: question("Q1", { status: "answered" }) } });
  assert.deepEqual(s.questions.map((q) => q.status), ["answered"]);
});
