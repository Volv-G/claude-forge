import test from "node:test";
import assert from "node:assert/strict";
import { distanceFromBottom, isStuck, showJumpButton, unseenCount } from "../src/util/chatScroll.ts";

test("distance from the bottom", () => {
  assert.equal(distanceFromBottom({ scrollHeight: 1000, scrollTop: 400, clientHeight: 500 }), 100);
});

test("the jump button shows only well away from the bottom", () => {
  assert.equal(showJumpButton(0), false);
  assert.equal(showJumpButton(150), false);
  assert.equal(showJumpButton(151), true);
});

test("near the bottom keeps following", () => {
  assert.equal(isStuck(10), true);
  assert.equal(isStuck(100), false);
});

test("unseen messages are counted", () => {
  assert.equal(unseenCount(12, 10), 2);
  assert.equal(unseenCount(5, 10), 0);
});
