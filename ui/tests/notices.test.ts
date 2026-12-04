import test from "node:test";
import assert from "node:assert/strict";
import { groupNotices, worstLevel } from "../src/util/notices.ts";
import type { LogEntry } from "../src/api/types/index.ts";

let seq = 0;
const notice = (run_id: string | undefined, level: "info" | "success" | "warning" | "error" = "info", text = "t"): LogEntry => ({
  seq: ++seq,
  ts: "2026-12-01T10:00:00Z",
  kind: "notice",
  level,
  text,
  run_id,
});
const text = (): LogEntry => ({ seq: ++seq, ts: "2026-12-01T10:00:00Z", kind: "agent_text", text: "hi" });

test("consecutive notices of one run collapse into a group", () => {
  const items = groupNotices([notice("r1"), notice("r1"), notice("r1")]);
  assert.equal(items.length, 1);
  assert.equal(items[0].type, "group");
  if (items[0].type === "group") assert.equal(items[0].notices.length, 3);
});

test("a single notice, notices without a run and other runs stay separate", () => {
  const items = groupNotices([notice("r1"), text(), notice(undefined), notice(undefined), notice("r2"), notice("r1")]);
  assert.deepEqual(
    items.map((i) => i.type),
    ["entry", "entry", "entry", "entry", "entry", "entry"],
  );
});

test("a different run or a message ends the group", () => {
  const items = groupNotices([notice("r1"), notice("r1"), notice("r2"), notice("r2"), text(), notice("r2"), notice("r2")]);
  assert.deepEqual(
    items.map((i) => i.type),
    ["group", "group", "entry", "group"],
  );
});

test("the worst level wins so failures are never hidden", () => {
  const items = groupNotices([notice("r1", "error"), notice("r1", "success")]);
  assert.equal(items[0].type, "group");
  if (items[0].type === "group") {
    assert.equal(worstLevel(items[0].notices), "error");
  }
});
