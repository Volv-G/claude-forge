import test from "node:test";
import assert from "node:assert/strict";
import { blockSource, isMultiLine, lineCopyText, nodeText, splitLines } from "../src/util/codeCopy.ts";

test("blockSource drops only one trailing newline and keeps whitespace", () => {
  assert.equal(blockSource("a\n  b\n"), "a\n  b");
  assert.equal(blockSource("a\n\n"), "a\n");
  assert.equal(blockSource("  x\t"), "  x\t");
  assert.equal(blockSource("a\r\nb\r\n"), "a\nb");
});

test("splitLines / isMultiLine", () => {
  assert.deepEqual(splitLines("one\n"), ["one"]);
  assert.deepEqual(splitLines("a\n\n  b\n"), ["a", "", "  b"]);
  assert.equal(isMultiLine("one\n"), false);
  assert.equal(isMultiLine("one"), false);
  assert.equal(isMultiLine("a\nb\n"), true);
  assert.equal(isMultiLine(""), false);
});

test("lineCopyText: exact line, none for empty lines", () => {
  assert.equal(lineCopyText("  indented "), "  indented ");
  assert.equal(lineCopyText(""), null);
  assert.equal(lineCopyText("   "), null);
});

test("nodeText flattens element trees", () => {
  const el = { props: { children: ["a", { props: { children: "b" } }, 3, null] } };
  assert.equal(nodeText(el), "ab3");
  assert.equal(nodeText("x\n"), "x\n");
});
