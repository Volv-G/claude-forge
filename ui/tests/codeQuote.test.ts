import test from "node:test";
import assert from "node:assert/strict";
import { contextLine, quoteCards, sourceLabel } from "../src/util/codeQuote.ts";
import type { CodeContext } from "../src/api/types/index.ts";

const base: CodeContext = { source: "vscode", path: "src/retry.rs" };

test("one card per range, with line refs and trimmed code", () => {
  const cards = quoteCards({
    ...base,
    ranges: [
      { start_line: 12, end_line: 20, code: "loop {\r\n  retry();\r\n}\n\n" },
      { start_line: 7, end_line: 7, code: "let x = 1;", truncated: true },
      { start_line: 30, end_line: 40 },
    ],
  });
  assert.deepEqual(cards, [
    { ref: "src/retry.rs:12-20", code: "loop {\n  retry();\n}", truncated: false },
    { ref: "src/retry.rs:7", code: "let x = 1;", truncated: true },
    { ref: "src/retry.rs:30-40", code: null, truncated: false },
  ]);
});

test("a whole-file question is one card without code", () => {
  assert.deepEqual(quoteCards(base), [{ ref: "src/retry.rs", code: null, truncated: false }]);
  assert.deepEqual(quoteCards({ ...base, ranges: [] }), [{ ref: "src/retry.rs", code: null, truncated: false }]);
});

test("the context line names branch, commit, worktree and local changes", () => {
  assert.equal(contextLine(base), "");
  assert.equal(contextLine({ ...base, branch: "main", commit: "1a2b3c4d5e6f" }), "branch main @ 1a2b3c4");
  assert.equal(contextLine({ ...base, commit: "1a2b3c4d5e6f" }), "commit 1a2b3c4");
  assert.equal(
    contextLine({ ...base, branch: "coder/x", worktree: "coder/x", dirty: true }),
    "branch coder/x · worktree coder/x · uncommitted changes",
  );
  assert.equal(sourceLabel(base), "VS Code");
});
