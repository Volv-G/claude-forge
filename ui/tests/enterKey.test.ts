import test from "node:test";
import assert from "node:assert/strict";
import { isSendEnter } from "../src/util/enterKey.ts";

test("plain Enter sends", () => {
  assert.equal(isSendEnter({ key: "Enter", shiftKey: false }), true);
});
test("Shift+Enter does not send", () => {
  assert.equal(isSendEnter({ key: "Enter", shiftKey: true }), false);
});
test("Enter during IME composition does not send", () => {
  assert.equal(isSendEnter({ key: "Enter", shiftKey: false, isComposing: true }), false);
});
test("other keys and modifier combos do not send", () => {
  assert.equal(isSendEnter({ key: "a", shiftKey: false }), false);
  assert.equal(isSendEnter({ key: "Enter", shiftKey: false, ctrlKey: true }), false);
});
