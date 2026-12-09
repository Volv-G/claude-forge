import test from "node:test";
import assert from "node:assert/strict";
import { insertAtCursor, insertIntoChat, projectRef, registerChatInput } from "../src/util/projectRef.ts";

test("the reference is the id when the name equals it, else name and id", () => {
  assert.equal(projectRef("demo-app", "demo-app"), "[project demo-app]");
  assert.equal(projectRef("Job apps", "p1"), "[project Job apps id:p1]");
  assert.equal(projectRef("A [odd]\nname", "p1"), "[project A odd name id:p1]");
  assert.equal(projectRef("", "p1"), "[project p1]");
});

test("insert at the caret, padding only where it touches text", () => {
  assert.deepEqual(insertAtCursor("", 0, 0, "[r]"), { value: "[r]", caret: 3 });
  assert.deepEqual(insertAtCursor("ab cd", 2, 2, "[r]"), { value: "ab [r] cd", caret: 6 });
  assert.deepEqual(insertAtCursor("ab ", 3, 3, "[r]"), { value: "ab [r]", caret: 6 });
  assert.deepEqual(insertAtCursor("ab cd", 1, 4, "[r]"), { value: "a [r] d", caret: 6 });
  assert.deepEqual(insertAtCursor("x\n", 2, 2, "[r]"), { value: "x\n[r]", caret: 5 });
  assert.deepEqual(insertAtCursor("abc", 99, 1, "[r]"), { value: "abc [r]", caret: 7 });
});

test("insertIntoChat uses the latest visible input, else reports none", () => {
  const got: string[] = [];
  assert.equal(insertIntoChat("[x]"), false);
  const off1 = registerChatInput({ visible: () => true, insert: (t) => got.push("a" + t) });
  const off2 = registerChatInput({ visible: () => false, insert: (t) => got.push("b" + t) });
  assert.equal(insertIntoChat("[x]"), true);
  assert.deepEqual(got, ["a[x]"]);
  off1();
  assert.equal(insertIntoChat("[x]"), false);
  off2();
});
