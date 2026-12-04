import test from "node:test";
import assert from "node:assert/strict";
import type { PinView } from "../src/api/types";
import { absoluteLink, detectPinRef, filterByLabel, labelCounts, movedPosition, parseLabels, pinChip, pinKindText, safeHref } from "../src/util/pins.ts";

const pin = (over: Partial<PinView>): PinView => ({
  id: "pin_1",
  target: { kind: "run", run_id: "r1" },
  title: "t",
  labels: [],
  pinned_by: { kind: "user", name: "ann" },
  pinned_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  href: "#/runs/r1",
  missing: false,
  resolved: {},
  ...over,
});

test("detects what a pasted ref is", () => {
  const k = (t: string) => detectPinRef(t)?.kind ?? null;
  const l = (t: string) => detectPinRef(t)?.label ?? null;
  assert.equal(l("https://github.com/o/r/pull/12/files"), "GitHub pull request");
  assert.equal(l("https://github.com/o/r/issues/3"), "GitHub issue");
  assert.equal(l("https://github.com/o/r/pull/12/commits/0123456"), "GitHub commit");
  assert.equal(l("https://github.com/o/r/commit/abcdef1"), "GitHub commit");
  assert.equal(l("https://github.com/o/r/blob/main/a.rs#L1-L5"), "GitHub file");
  assert.equal(l("https://github.com/o/r/tree/main/docs"), "GitHub folder");
  assert.equal(l("https://github.com/o/r/releases/tag/v1"), "GitHub release");
  assert.equal(l("https://github.com/o/r"), "GitHub repository");
  assert.equal(k("https://example.com/x"), "url");
  assert.equal(k("https://forge.local/#/projects/p?msg=4"), "chat_message");
  assert.equal(k("#/overseer?msg=4"), "chat_message");
  assert.equal(k("https://f/#/runs/r1"), "run");
  assert.equal(k("https://f/#/runs/r1?exec=code%233"), "execution");
  assert.equal(k("https://f/#/runs/r1?exec=code%233&msg=7"), "log_entry");
  assert.equal(k("run:abc"), "run");
  assert.equal(k("exec:r1/code#3"), "execution");
  assert.equal(k("log:r1/code#3#5"), "log_entry");
  assert.equal(k(""), null);
  assert.equal(k("nonsense"), null);
  assert.equal(k("chat:3"), null);
});

test("labels, links and moving", () => {
  assert.deepEqual(parseLabels(" a, b ,, c "), ["a", "b", "c"]);
  assert.equal(safeHref("#/runs/r"), "#/runs/r");
  assert.equal(safeHref("https://x.dev/a"), "https://x.dev/a");
  assert.equal(safeHref("javascript:alert(1)"), null);
  assert.equal(safeHref("data:text/html,x"), null);
  const base = { origin: "https://forge.example", pathname: "/forge/" };
  assert.equal(absoluteLink("#/runs/r", base), "https://forge.example/forge/#/runs/r");
  assert.equal(absoluteLink("https://github.com/o/r", base), "https://github.com/o/r");
  assert.equal(movedPosition(["a", "b", "c"], "b", -1), 0);
  assert.equal(movedPosition(["a", "b", "c"], "b", 1), 2);
  assert.equal(movedPosition(["a", "b", "c"], "a", -1), null);
  assert.equal(movedPosition(["a", "b", "c"], "c", 1), null);
  assert.equal(movedPosition(["a"], "zz", 1), null);
});

test("label filter", () => {
  const ps = [pin({ id: "1", labels: ["x", "y"] }), pin({ id: "2", labels: ["y"] }), pin({ id: "3" })];
  assert.deepEqual(labelCounts(ps), [["y", 2], ["x", 1]]);
  assert.deepEqual(filterByLabel(ps, "y").map((p) => p.id), ["1", "2"]);
  assert.equal(filterByLabel(ps, null).length, 3);
});

test("chips and kind text", () => {
  assert.equal(pinChip(pin({ missing: true }))?.text, "missing");
  assert.deepEqual(pinChip(pin({ resolved: { status: "failed" } })), { text: "failed", tone: "failed" });
  const gh = pin({ target: { kind: "github", url: "u", owner: "o", repo: "r", entity: "pr", number: 3 }, meta: { state: "merged" } });
  assert.equal(pinChip(gh)?.text, "merged");
  assert.equal(pinKindText(gh), "PR · o/r");
  assert.equal(pinChip(pin({ target: { kind: "url", url: "https://a.b/c" } })), null);
  assert.equal(pinKindText(pin({ target: { kind: "url", url: "https://a.b/c" } })), "a.b");
  assert.equal(pinKindText(pin({ resolved: { pipeline: "dev-loop", label: "fix" } })), "run · dev-loop / fix");
  assert.equal(pinKindText(pin({ target: { kind: "log_entry", run_id: "r", exec_id: "e#1", seq: 3 }, resolved: { node: "code", worker: "coder" } })), "log entry · code · coder");
});
