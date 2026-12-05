import test from "node:test";
import assert from "node:assert/strict";
import { changeTexts, evidenceHref, headlinePairs, improvementsHref, lineDiff, measurementText, proposalActions, savingsText, statusTone } from "../src/util/improvements.ts";
import { parseRoute } from "../src/util/routes.ts";

test("what the user may do with a proposal", () => {
  assert.deepEqual(proposalActions({ status: "proposed" }), ["approve", "reject"]);
  assert.deepEqual(proposalActions({ status: "applied" }), ["revert"]);
  for (const s of ["approved", "rejected", "apply_failed", "reverted", "superseded"] as const) assert.deepEqual(proposalActions({ status: s }), [], s);
  assert.equal(statusTone("applied"), "st-succeeded");
  assert.equal(statusTone("apply_failed"), "st-failed");
});

test("savings, evidence links, hrefs and headline", () => {
  assert.equal(savingsText({ usd_per_week: 3.2, minutes_per_week: 40.4, basis: "x" }), "about $3.20 and 40 min a week");
  assert.equal(savingsText({ usd_per_week: 0, minutes_per_week: 12, basis: "x" }), "about 12 min a week");
  assert.equal(savingsText({ usd_per_week: 0, minutes_per_week: 0, basis: "x" }), null);
  assert.equal(savingsText(null), null);
  assert.equal(evidenceHref("#/runs/r1?exec=code#1"), "#/runs/r1?exec=code#1");
  assert.equal(evidenceHref("javascript:alert(1)"), null);
  assert.equal(evidenceHref("https://evil.example"), null);
  assert.equal(improvementsHref("my proj"), "#/projects/my%20proj/improvements");
  assert.equal(improvementsHref(null, "r 1"), "#/overseer/improvements?report=r%201");
  assert.deepEqual(headlinePairs({ spend_usd: 12.345, top: "coder", nested: { a: 1 } }), [["spend usd", "12.35"], ["top", "coder"]]);
});

test("routes", () => {
  assert.deepEqual(parseRoute("#/projects/p/improvements").route, { kind: "improvements", projectId: "p", report: null });
  assert.deepEqual(parseRoute("#/projects/p/improvements?report=r1").route, { kind: "improvements", projectId: "p", report: "r1" });
  assert.deepEqual(parseRoute("#/overseer/improvements?report=r1").route, { kind: "improvements", projectId: null, report: "r1" });
  assert.equal(parseRoute("#/overseer/improvements").section, "overseer");
  assert.equal(parseRoute("#/projects/p/improvements").section, "projects");
});

test("the before and after texts of every change", () => {
  const t = changeTexts({ kind: "role_extras", role: "coder", extras: "new" }, { kind: "role_extras", extras: "old" });
  assert.deepEqual([t.before, t.after], ["old", "new"]);
  const m = changeTexts({ kind: "role_model", role: "coder", model: "opus", effort: "high" }, { kind: "model", model: null, effort: null });
  assert.equal(m.before, "model: default\neffort: default");
  assert.equal(m.after, "model: opus\neffort: high");
  assert.match(changeTexts({ kind: "type_default", type: "coder", model: "opus" }, { kind: "model" }).label, /coder type/);
  const p = changeTexts({ kind: "pipeline", name: "dev-loop", yaml: "name: dev-loop" }, { kind: "pipeline", text: null, built_in: true });
  assert.match(p.before, /built-in dev-loop/);
  assert.equal(changeTexts({ kind: "setting", field: "knowledge_k", value: 5 }, { kind: "setting", value: 3 }).before, "3");
  assert.equal(changeTexts({ kind: "advice", text: "split it" }, { kind: "none" }).after, "split it");
});

test("line diff", () => {
  assert.deepEqual(lineDiff("a\nb\nc", "a\nB\nc"), [
    { kind: "same", text: "a" },
    { kind: "del", text: "b" },
    { kind: "add", text: "B" },
    { kind: "same", text: "c" },
  ]);
  assert.deepEqual(lineDiff("", "x\ny").map((l) => l.kind), ["add", "add"]);
  assert.deepEqual(lineDiff("x", "").map((l) => l.kind), ["del"]);
  assert.deepEqual(lineDiff("same", "same"), [{ kind: "same", text: "same" }]);
  // an insertion in the middle keeps both ends
  const d = lineDiff("1\n2\n4\n5", "1\n2\n3\n4\n5");
  assert.deepEqual(d.filter((l) => l.kind !== "same"), [{ kind: "add", text: "3" }]);
  // a huge middle falls back to delete-all / add-all
  const big = (p: string) => Array.from({ length: 600 }, (_, i) => `${p}${i}`).join("\n");
  const f = lineDiff(big("a"), big("b"));
  assert.equal(f.filter((l) => l.kind === "del").length, 600);
});

test("measurement cards", () => {
  assert.equal(measurementText(null), "not measured yet");
  assert.equal(measurementText({ measured_at: "", summary: { insufficient: true } }), "insufficient data");
  assert.equal(measurementText({ measured_at: "", summary: { before: 2.5, after: 1.25, before_n: 8, after_n: 6 } }), "2.5 → 1.25 (n = 8 → 6)");
  assert.equal(measurementText({ measured_at: "", summary: { before: 2, after: 3, verdict: "worse" } }), "2 → 3 — worse");
});
