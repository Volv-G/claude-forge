import test from "node:test";
import assert from "node:assert/strict";
import { lineDiff } from "../src/util/diff.ts";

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
