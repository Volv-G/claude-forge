import test from "node:test";
import assert from "node:assert/strict";
import {
  clampPanelWidth,
  defaultPanelWidth,
  findSourceSpan,
  insertQuote,
  markdownForSelection,
  removeImageMarker,
  toBlockquote,
} from "../src/util/selection.ts";

const SRC = "# Title\n\nSome **bold text** and `code` here.\n\n- item one\n- item two with [a link](http://x.y/z)\n\nrepeat\n\nrepeat";

test("whole message copies the full source", () => {
  const r = findSourceSpan(SRC, "Title\nSome bold text and code here.\nitem one\nitem two with a link\nrepeat\nrepeat");
  assert.equal(r?.whole, true);
  assert.equal(markdownForSelection(SRC, "Title Some bold text and code here. item one item two with a link repeat repeat"), SRC);
});

test("partial selection maps to the smallest span, with wrapping markup", () => {
  assert.equal(markdownForSelection(SRC, "bold text"), "**bold text**");
  assert.equal(markdownForSelection(SRC, "bold"), "bold");
  assert.equal(markdownForSelection(SRC, "a link"), "[a link](http://x.y/z)");
  assert.equal(markdownForSelection(SRC, "code"), "`code`");
});

test("multi-line selection keeps list markup", () => {
  assert.equal(markdownForSelection(SRC, "item one\nitem two"), "- item one\n- item two");
});

test("repeated text uses the hint", () => {
  const a = findSourceSpan(SRC, "repeat", 0)!;
  const b = findSourceSpan(SRC, "repeat", 1000)!;
  assert.ok(a.start < b.start);
});

test("no match falls back to the plain text", () => {
  assert.equal(markdownForSelection(SRC, "  nothing like this "), "nothing like this");
  assert.equal(findSourceSpan(SRC, "   "), null);
});

test("image markers and blockquotes are skipped", () => {
  const s = "> quoted line\n\nbefore [image-1] after";
  assert.equal(markdownForSelection(s, "before after"), "before [image-1] after");
  assert.equal(markdownForSelection(s, "quoted line"), "quoted line");
  assert.equal(findSourceSpan(s, "quoted line\nbefore after")?.whole, true);
});

test("toBlockquote", () => {
  assert.equal(toBlockquote("a\n\nb\n"), "> a\n>\n> b");
});

test("insertQuote at line start / mid-line / with a selection", () => {
  assert.deepEqual(insertQuote("", 0, 0, "hi"), { value: "> hi\n\n", caret: 6 });
  const mid = insertQuote("abc", 3, 3, "q");
  assert.equal(mid.value, "abc\n> q\n\n");
  assert.equal(mid.caret, mid.value.length);
  const inner = insertQuote("ab\ncd", 2, 2, "q");
  assert.equal(inner.value, "ab\n> q\n\n\ncd");
  assert.equal(inner.value.slice(inner.caret), "\ncd");
  assert.equal(insertQuote("x\n", 2, 2, "q").value, "x\n> q\n\n");
});

test("removeImageMarker", () => {
  assert.equal(removeImageMarker("see [image-1] here", "image-1"), "see here");
  assert.equal(removeImageMarker("[image-1]\ntext [image-2]", "image-1"), "\ntext [image-2]");
  assert.equal(removeImageMarker("[image-1] [image-10]", "image-1"), "[image-10]");
});

test("panel width bounds", () => {
  assert.equal(clampPanelWidth(100, 1600), 280);
  assert.equal(clampPanelWidth(5000, 1600), 960);
  assert.equal(clampPanelWidth(5000, 1000), 600);
  assert.equal(defaultPanelWidth(1600), 416);
  assert.equal(defaultPanelWidth(1100), 320);
});
