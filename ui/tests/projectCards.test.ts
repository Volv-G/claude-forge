import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { cardActivity, cardSections, summaryToCard } from "../src/util/projectCard.ts";
import { projectState } from "../src/util/projectState.ts";
import type { ProjectSummary } from "../src/api/types/index.ts";

const src = (f: string) => readFileSync(new URL(`../src/${f}`, import.meta.url), "utf8");

function summary(id: string, extra: Partial<ProjectSummary> = {}): ProjectSummary {
  return { id, name: id, workspace: `C:/w/${id}`, created_at: "2026-01-01T00:00:00Z", worker_count: 1, pipeline_count: 0, run_count: 0, active_runs: 0, prime_busy: false, ...extra };
}

test("a project list entry becomes a card with every field the card shows", () => {
  const c = summaryToCard(
    summary("a", { description: "d", status: "Doing x", active_runs: 2, open_questions: 3, prime_busy: true, busy_workers: 1, last_activity: "2026-02-01T00:00:00Z", paused_at: "2026-02-02T00:00:00Z" }),
  );
  assert.equal(c.name, "a");
  assert.equal(c.status, "Doing x");
  assert.equal(c.description, "d");
  assert.equal(c.workspace, "C:/w/a");
  assert.equal(c.active_runs, 2);
  assert.equal(c.open_questions, 3);
  assert.equal(c.paused, true);
  assert.equal(c.archived, false);
  assert.equal(c.last_activity, "2026-02-01T00:00:00Z");
  assert.deepEqual([c.prime.busy, c.prime.state], [true, "working"]);
  // Unknown on the list: the card leaves these out instead of showing wrong values.
  assert.equal(c.prime.can_edit, undefined);
  assert.equal(c.spend, undefined);
  assert.equal(summaryToCard(summary("b", { archived_at: "x" })).archived, true);
  assert.equal(summaryToCard(summary("c")).open_questions, 0);
});

test("the state badge activity comes from the whole project, the same for both pages", () => {
  const c = summaryToCard(summary("a", { active_runs: 1, busy_workers: 2, prime_busy: false }));
  const a = cardActivity(c);
  assert.deepEqual([a.activeRuns, a.busyWorkers, a.primeBusy, a.paused, a.openQuestions], [1, 2, false, false, 0]);
  assert.ok(projectState(a));
  assert.equal(cardActivity({ ...c, paused: true }).paused, true);
});

test("cards split into active then archived, keeping the given order (filtered and sorted by the caller)", () => {
  const cards = ["z", "a", "m"].map((id, i) => summaryToCard(summary(id, i === 1 ? { archived_at: "x" } : {})));
  const { active, archived } = cardSections(cards);
  assert.deepEqual(active.map((c) => c.id), ["z", "m"]);
  assert.deepEqual(archived.map((c) => c.id), ["a"]);
});

test("the overseer page and the Projects page both render the shared card list", () => {
  assert.match(src("pages/OverseerPage.tsx"), /<ProjectCardList/);
  assert.doesNotMatch(src("pages/OverseerPage.tsx"), /function ProjectCard|function CardMenu/);
  const list = src("components/project/ProjectList.tsx");
  assert.match(list, /<ProjectCardList/);
  assert.match(list, /onNew/, "create stays on the Projects page");
  assert.doesNotMatch(list, /ProjectStateBadge/, "the badge comes from the shared card");
});

test("the shared card keeps the overseer card's structure and classes", () => {
  const card = src("components/project/ProjectCards.tsx");
  for (const cls of ["ov-card", "ov-card-top", "ov-dot", "ov-name", "ov-status", "ov-meta", "ov-model", "ov-cards"]) assert.match(card, new RegExp(cls), cls);
  for (const part of ["ProjectRefMenu", "ProjectStateBadge", "QuestionChip", "CardMenu", "spendLine", "activityLabel", "running</span>"]) assert.match(card, new RegExp(part), part);
  assert.match(card, /Archive project/);
  assert.match(card, /Restore project/);
});

test("the card grid is responsive and the list does not clip on the Projects page", () => {
  const css = src("chat.css");
  assert.match(css, /\.ov-cards \{[^}]*display: grid;[^}]*repeat\(auto-fill, minmax\(/);
  assert.match(css, /\.ov-cards\.flow \{[^}]*overflow: visible/);
});
