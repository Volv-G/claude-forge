import test from "node:test";
import assert from "node:assert/strict";
import { turnChip, turnChipHref } from "../src/util/turnStatus.ts";
import type { TurnStatus } from "../src/api/types/index.ts";

const t = (status: string, over: Partial<TurnStatus> = {}): TurnStatus => ({ status, summary: "", started_at: "2026-01-01T00:00:00Z", retries: 0, ...over });

test("no status, no chip", () => {
  assert.equal(turnChip(undefined), null);
  assert.equal(turnChip(null), null);
});

test("chips of the known statuses", () => {
  assert.deepEqual(
    ["done", "waiting_for_run", "waiting_for_human", "blocked", "unfinished", "interrupted", "running"].map((s) => turnChip(t(s))?.label),
    ["done", "waiting for run", "waiting for you", "blocked", "unfinished", "interrupted", "running"],
  );
  assert.equal(turnChip(t("done"))?.tone, "ok");
  assert.equal(turnChip(t("waiting_for_human"))?.tone, "warn");
  assert.equal(turnChip(t("unfinished"))?.tone, "err");
});

test("tooltips carry the details", () => {
  assert.match(turnChip(t("waiting_for_run", { run_ids: ["r1", "r2"], summary: "tests" }))!.title, /r1, r2: tests/);
  assert.match(turnChip(t("blocked", { reason: "no credentials" }))!.title, /no credentials/);
  assert.match(turnChip(t("unfinished", { retries: 2, summary: "stopped" }))!.title, /after 2 reminder/);
});

test("waiting for you links the project's questions", () => {
  const chip = turnChip(t("waiting_for_human", { question_id: "Q3" }));
  assert.equal(chip?.questionId, "Q3");
  assert.equal(turnChipHref("my proj", chip), "#/projects/my%20proj");
  assert.equal(turnChipHref("p", turnChip(t("done"))), undefined);
  assert.equal(turnChipHref("p", null), undefined);
});

test("an unknown status shows as plain text", () => {
  const chip = turnChip(t("on_hold_somehow"));
  assert.equal(chip?.label, "on hold somehow");
  assert.equal(chip?.tone, "off");
});
