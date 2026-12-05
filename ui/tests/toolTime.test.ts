import test from "node:test";
import assert from "node:assert/strict";
import { fmtShortTime, toolElapsed } from "../src/util/format.ts";

const t0 = "2026-12-04T10:00:00Z";

test("toolElapsed: finished call is call to result", () => {
  assert.equal(toolElapsed(t0, "2026-12-04T10:00:12Z"), "12s");
  assert.equal(toolElapsed(t0, "2026-12-04T10:03:05Z"), "3m 05s");
});

test("toolElapsed: ongoing call counts up to now", () => {
  assert.equal(toolElapsed(t0, undefined, Date.parse("2026-12-04T10:00:45Z")), "45s");
  assert.equal(toolElapsed(t0, undefined, Date.parse("2026-12-04T10:03:05Z")), "3m 05s");
});

test("toolElapsed: skew clamps to 0, missing or bad timestamps give nothing", () => {
  assert.equal(toolElapsed(t0, undefined, Date.parse("2026-12-04T09:59:00Z")), "0s");
  assert.equal(toolElapsed(undefined, t0), "");
  assert.equal(toolElapsed("nope", t0), "");
});

test("fmtShortTime: time only today, date added otherwise", () => {
  const now = new Date(2026, 11, 4, 12, 0, 0);
  const today = new Date(2026, 11, 4, 9, 5, 0).toISOString();
  const older = new Date(2026, 11, 1, 9, 5, 0).toISOString();
  assert.ok(!/Dec/.test(fmtShortTime(today, now)));
  assert.match(fmtShortTime(older, now), /Dec/);
  assert.equal(fmtShortTime(undefined), "–");
});
