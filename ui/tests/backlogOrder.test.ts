import test from "node:test";
import assert from "node:assert/strict";
import type { BacklogSummary } from "../src/api/types/index.ts";
import { backlogOrder, backlogRank } from "../src/util/backlog.ts";

const row = (id: string, state: BacklogSummary["state"], updated_at?: string, counts: Record<string, number> = {}, created_at?: string): BacklogSummary => ({
  id,
  title: id,
  state,
  counts,
  cost_usd: 0,
  rev: 1,
  updated_at,
  created_at,
});

test("backlogRank: waiting for you, then active, paused, the rest", () => {
  assert.equal(backlogRank(row("a", "paused", undefined, { waiting_for_human: 1 })), 0);
  assert.equal(backlogRank(row("a", "active", undefined, { merge_conflict: 1, running: 2 })), 0);
  assert.equal(backlogRank(row("a", "active", undefined, { running: 1 })), 1);
  assert.equal(backlogRank(row("a", "paused")), 2);
  for (const s of ["idle", "done", "stopped"] as const) assert.equal(backlogRank(row("a", s)), 3);
});

test("backlogOrder: by group, newest change first, then by id", () => {
  const rows = [
    row("alpha", "done", "2026-03-05T00:00:00Z"),
    row("beta", "active", "2026-03-01T00:00:00Z"),
    row("gamma", "paused", "2026-03-04T00:00:00Z"),
    row("delta", "active", "2026-03-03T00:00:00Z"),
    row("eps", "active", "2026-02-01T00:00:00Z", { waiting_for_human: 1 }),
    row("zeta", "idle", "2026-03-06T00:00:00Z"),
    row("eta", "idle", undefined, {}, "2026-03-07T00:00:00Z"),
    row("theta", "idle"),
    row("iota", "idle"),
  ];
  assert.deepEqual(
    backlogOrder(rows).map((r) => r.id),
    ["eps", "delta", "beta", "gamma", "eta", "zeta", "alpha", "iota", "theta"],
  );
  // The input is left as it was.
  assert.equal(rows[0].id, "alpha");
});
