import test from "node:test";
import assert from "node:assert/strict";
import { bannerFor, canResume, chatHeldText, pauseChoices, scopeLabel, usageWaitChip } from "../src/util/usageHold.ts";
import type { HoldView, UsageHold } from "../src/api/types/index.ts";

const now = new Date("2026-12-06T18:00:00Z");
const fmt = (iso: string) => `<${iso.slice(11, 16)}>`;
const hold = (over: Partial<UsageHold> = {}): UsageHold => ({
  since: "2026-12-06T17:00:00Z",
  until: "2026-12-06T21:01:00Z",
  reason: "limit",
  scope: "five_hour",
  tz: "America/Los_Angeles",
  message: "You've hit your 5-hour limit · resets 1pm (America/Los_Angeles)",
  failed_probes: 0,
  ...over,
});
const view = (over: Partial<HoldView> = {}): HoldView => ({ hold: hold(), probing: false, lapsed: false, waiting: { agent_nodes: 3, chats: 1 }, ...over });

test("no hold, no banner", () => {
  assert.equal(bannerFor(null, now, fmt), null);
  assert.equal(bannerFor(view({ hold: null }), now, fmt), null);
});

test("a limit in force names the scope, the time and who waits", () => {
  const b = bannerFor(view(), now, fmt)!;
  assert.equal(b.kind, "limit");
  assert.equal(b.text, "Claude usage limit reached (5-hour); agents paused until <21:01>. 3 agent nodes and 1 chat waiting.");
  assert.ok(b.resumable);
  assert.match(b.title!, /America\/Los_Angeles/);
});

test("a manual hold names the user and the note", () => {
  const b = bannerFor(view({ hold: hold({ reason: "manual", by: "alice", message: "upgrade", scope: undefined, tz: undefined }), waiting: { agent_nodes: 0, chats: 0 } }), now, fmt)!;
  assert.equal(b.kind, "manual");
  assert.equal(b.text, "Agents paused by alice until <21:01>: upgrade.");
  assert.ok(b.resumable);
});

test("probing and lapsed holds show no time and can't be resumed", () => {
  const p = bannerFor(view({ probing: true }), now, fmt)!;
  assert.equal(p.kind, "probing");
  assert.ok(!p.resumable && !p.text.includes("<"));
  const l = bannerFor(view({ lapsed: true }), now, fmt)!;
  assert.equal(l.kind, "lapsed");
  assert.ok(!l.resumable && !l.text.includes("<"));
  // `until` passed since the last poll: lapsed too.
  assert.equal(bannerFor(view({ hold: hold({ until: "2026-12-06T17:59:00Z" }) }), now, fmt)!.kind, "lapsed");
});

test("chips for waiting nodes and paused chats", () => {
  assert.equal(usageWaitChip(undefined, now, fmt), null);
  assert.equal(usageWaitChip({ since: "2026-12-06T17:00:00Z", until: "2026-12-06T21:01:00Z" }, now, fmt), "waiting for usage limit · until <21:01>");
  assert.equal(usageWaitChip({ since: "2026-12-06T17:00:00Z", until: "2026-12-06T17:30:00Z" }, now, fmt), "waiting for usage limit");
  assert.equal(chatHeldText(undefined, now, fmt), null);
  assert.equal(chatHeldText("2026-12-06T21:01:00Z", now, fmt), "paused for usage limit until <21:01>");
});

test("scope labels and pause choices", () => {
  assert.equal(scopeLabel("weekly_opus"), "Opus weekly");
  assert.equal(scopeLabel(undefined), "usage");
  const c = pauseChoices(now);
  assert.deepEqual(c.map((x) => x.label), ["1 hour", "5 hours", "tomorrow 9:00"]);
  assert.equal(c[0].until.getTime() - now.getTime(), 3600_000);
  assert.ok(c[2].until.getTime() > now.getTime());
});

test("resume now needs the prime role and a hold in force", () => {
  const b = bannerFor(view(), now, fmt);
  assert.ok(canResume(b, true));
  assert.ok(!canResume(b, false));
  assert.ok(!canResume(bannerFor(view({ probing: true }), now, fmt), true));
});
