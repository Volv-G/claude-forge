import test from "node:test";
import assert from "node:assert/strict";
import {
  equalsText,
  fmtUntil,
  outcomeText,
  parseArguments,
  parseEquals,
  sourceSummary,
  stateLine,
  summarizeHistorySource,
  targetSummary,
  webhookUrl,
} from "../src/util/triggers.ts";
import type { Trigger } from "../src/api/types/index.ts";

test("webhook URLs are full and keep the app prefix", () => {
  assert.equal(webhookUrl("https://host.example/forge/", "my proj", "push"), "https://host.example/forge/hooks/my%20proj/push");
  assert.equal(webhookUrl("https://host.example/forge/index.html", "p", "t"), "https://host.example/forge/hooks/p/t");
  assert.equal(webhookUrl("http://127.0.0.1:7300/", "p", "t"), "http://127.0.0.1:7300/hooks/p/t");
});

test("summaries", () => {
  assert.equal(sourceSummary({ kind: "schedule", cron: "0 3 * * *", timezone: "UTC" }), "cron 0 3 * * * (UTC)");
  assert.equal(sourceSummary({ kind: "schedule", every: "15m" }), "every 15m");
  assert.equal(sourceSummary({ kind: "webhook", github_secret: "…abcd" }), "webhook (GitHub-signed)");
  assert.equal(sourceSummary({ kind: "event", type: "run.failed", source_kind: "run", where: [{ path: "pipeline", equals: "dev" }] }), 'on run.failed from run where pipeline="dev"');
  assert.equal(sourceSummary({ kind: "manual" }), "manual");
  assert.equal(targetSummary({ kind: "run", pipeline: "dev-loop", worktree: "coder/ci" }), "run dev-loop in coder/ci");
  assert.equal(targetSummary({ kind: "prime", message: "x" }), "message Prime");
  assert.equal(targetSummary({ kind: "worker", name: "coder", message: "x" }), "message worker coder");
  assert.equal(targetSummary({ kind: "worker", name: "coder", worktree: "coder/x", message: "x" }), "message worker coder@coder/x");
  assert.equal(outcomeText({ status: "skipped", reason: "overlap: x" }), "skipped: overlap: x");
  assert.equal(outcomeText({ status: "started", run_id: "r" }), "started a run");
  assert.equal(outcomeText(undefined), "");
  assert.equal(summarizeHistorySource({ at: "", source: { kind: "webhook", method: "POST", content_type: "application/json", body_size: 17, verified: true }, outcome: { status: "started" } }), "webhook POST application/json, 17 B, verified");
});

test("fmtUntil", () => {
  const now = Date.parse("2026-12-02T10:00:00Z");
  assert.equal(fmtUntil("2026-12-02T10:00:00Z", now), "now");
  assert.equal(fmtUntil("2026-12-02T10:00:30Z", now), "in 30s");
  assert.equal(fmtUntil("2026-12-02T10:15:00Z", now), "in 15m");
  assert.equal(fmtUntil("2026-12-02T15:00:00Z", now), "in 5h");
  assert.equal(fmtUntil("2026-12-05T10:00:00Z", now), "in 3d");
  assert.equal(fmtUntil(null, now), "–");
});

test("state line shows next fire for enabled schedules, last result otherwise", () => {
  const now = Date.parse("2026-12-02T10:00:00Z");
  const t: Trigger = {
    id: "n", name: "N", enabled: true, source: { kind: "schedule", cron: "0 3 * * *", timezone: "UTC" }, target: { kind: "prime", message: "m" },
    overlap: "skip", caps: {}, created_at: "2026-12-01T00:00:00Z", next_fire: "2026-12-02T17:00:00Z",
    last_fired_at: "2026-12-01T03:00:00Z", last_result: { status: "started", run_id: "r" },
  };
  const rel = () => "7h ago";
  assert.equal(stateLine(t, rel, now), "cron 0 3 * * * (UTC) · next in 7h · fired 7h ago · started a run");
  assert.equal(stateLine({ ...t, enabled: false }, rel, now), "cron 0 3 * * * (UTC) · paused · fired 7h ago · started a run");
});

test("arguments editor accepts only JSON objects", () => {
  assert.deepEqual(parseArguments(""), { value: {} });
  assert.deepEqual(parseArguments('{"a": "{{ body.x }}", "n": 2}'), { value: { a: "{{ body.x }}", n: 2 } });
  assert.ok("error" in parseArguments("[1]"));
  assert.ok("error" in parseArguments("null"));
  assert.ok("error" in parseArguments("{oops"));
});

test("where values keep simple types", () => {
  assert.equal(parseEquals("3"), 3);
  assert.equal(parseEquals("true"), true);
  assert.equal(parseEquals("null"), null);
  assert.equal(parseEquals("dev-loop"), "dev-loop");
  assert.equal(parseEquals("1.5"), 1.5);
  assert.equal(equalsText("x"), "x");
  assert.equal(equalsText(3), "3");
  assert.equal(equalsText(true), "true");
});
