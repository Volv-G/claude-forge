import test from "node:test";
import assert from "node:assert/strict";
import {
  buildContext,
  describeRef,
  forgePath,
  mergeRanges,
  normalizeRelPath,
  rangesFromSelections,
  selectionToRange,
  truncateToBytes,
  type SelectionLike,
} from "../src/context";

const sel = (sl: number, sc: number, el: number, ec: number): SelectionLike => ({
  start: { line: sl, character: sc },
  end: { line: el, character: ec },
  isEmpty: sl === el && sc === ec,
});

const FILE = Array.from({ length: 50 }, (_, i) => `line ${i + 1}`);
const getText = (s: number, e: number) => FILE.slice(s - 1, e).join("\n");

test("selections become 1-based line ranges; a selection ending at column 0 drops that line", () => {
  assert.deepEqual(selectionToRange(sel(11, 4, 19, 2)), { start: 12, end: 20 });
  assert.deepEqual(selectionToRange(sel(11, 0, 20, 0)), { start: 12, end: 20 });
  assert.deepEqual(selectionToRange(sel(5, 3, 5, 3)), { start: 6, end: 6 });
});

test("the cursor line without a selection; several selections merged when they overlap or touch", () => {
  assert.deepEqual(rangesFromSelections([sel(6, 2, 6, 2)]), [{ start: 7, end: 7 }]);
  assert.deepEqual(rangesFromSelections([sel(6, 2, 6, 2), sel(9, 0, 10, 4)]), [{ start: 10, end: 11 }], "empty cursors are ignored when something is selected");
  assert.deepEqual(mergeRanges([{ start: 30, end: 35 }, { start: 1, end: 3 }, { start: 4, end: 6 }, { start: 33, end: 40 }]), [
    { start: 1, end: 6 },
    { start: 30, end: 40 },
  ]);
});

test("paths: separators, the subdir prefix", () => {
  assert.equal(normalizeRelPath(".\\src\\a.rs"), "src/a.rs");
  assert.equal(forgePath("", "src/a.rs"), "src/a.rs");
  assert.equal(forgePath("crates/core/", "src\\lib.rs"), "crates/core/src/lib.rs");
});

test("a selection carries its code and the checkout", () => {
  const c = buildContext({
    relPath: "src/retry.rs",
    subdir: "",
    ranges: [{ start: 12, end: 14 }],
    lineCount: 50,
    getText,
    maxBytes: 16384,
    language: "rust",
    branch: "main",
    commit: "1a2b3c4d",
    dirty: true,
    worktree: "coder/x",
  });
  assert.deepEqual(c, {
    source: "vscode",
    path: "src/retry.rs",
    ranges: [{ start_line: 12, end_line: 14, code: "line 12\nline 13\nline 14" }],
    language: "rust",
    branch: "main",
    commit: "1a2b3c4d",
    dirty: true,
    worktree: "coder/x",
  });
  assert.equal(describeRef(c), "src/retry.rs:12-14");
});

test("the byte cap fills ranges in order, cuts at line ends and marks the rest truncated", () => {
  const c = buildContext({ relPath: "a.txt", subdir: "", ranges: [{ start: 1, end: 2 }, { start: 10, end: 12 }, { start: 20, end: 20 }], lineCount: 50, getText, maxBytes: 16, language: "<bad>" });
  assert.deepEqual(c.ranges, [
    { start_line: 1, end_line: 2, code: "line 1\nline 2" },
    { start_line: 10, end_line: 12, truncated: true },
    { start_line: 20, end_line: 20, truncated: true },
  ]);
  assert.equal(c.language, undefined, "invalid language ids are dropped");
  assert.equal(describeRef(c), "a.txt:1-2 (+2 more)");
  const tight = buildContext({ relPath: "a.txt", subdir: "", ranges: [{ start: 1, end: 3 }], lineCount: 50, getText, maxBytes: 15 });
  assert.deepEqual(tight.ranges, [{ start_line: 1, end_line: 3, code: "line 1\nline 2", truncated: true }]);
});

test("the whole file is one range over all lines, cut to the cap", () => {
  const c = buildContext({ relPath: "a.txt", subdir: "sub", ranges: null, lineCount: 50, getText, maxBytes: 100 });
  assert.equal(c.path, "sub/a.txt");
  assert.equal(c.ranges!.length, 1);
  assert.equal(c.ranges![0].start_line, 1);
  assert.equal(c.ranges![0].end_line, 50);
  assert.equal(c.ranges![0].truncated, true);
  assert.ok(Buffer.byteLength(c.ranges![0].code!) <= 100);
  assert.ok(c.ranges![0].code!.startsWith("line 1\nline 2"));
});

test("truncation respects multi-byte characters", () => {
  assert.deepEqual(truncateToBytes("ä".repeat(300), 201), { text: "ä".repeat(100), truncated: true });
  assert.deepEqual(truncateToBytes("a much too long line", 5), { text: "", truncated: true }, "tiny budgets take no partial line");
  assert.deepEqual(truncateToBytes("abc", 3), { text: "abc", truncated: false });
  assert.deepEqual(truncateToBytes("abc", 0), { text: "", truncated: true });
});
