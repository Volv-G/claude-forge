import test from "node:test";
import assert from "node:assert/strict";
import { closedMenu, messageMenuReducer as step, type MessageMenuState } from "../src/util/messageMenu.ts";

const a1 = { seq: 1, top: 10, right: 5 };
const a2 = { seq: 2, top: 80, right: 5 };
const shown: MessageMenuState = { at: a1, open: false };
const opened: MessageMenuState = { at: a1, open: true };

test("messageMenu: closed button follows the pointer", () => {
  assert.deepEqual(step(closedMenu, { type: "hover", anchor: a1 }), shown);
  assert.equal(step(shown, { type: "hover", anchor: { ...a1, top: 99 } }), shown, "same message keeps its place");
  assert.deepEqual(step(shown, { type: "hover", anchor: a2 }), { at: a2, open: false });
  assert.deepEqual(step(shown, { type: "leave" }), closedMenu);
});

test("messageMenu: toggle opens and closes, only with a button", () => {
  assert.deepEqual(step(shown, { type: "toggle" }), opened);
  assert.deepEqual(step(opened, { type: "toggle" }), shown);
  assert.equal(step(closedMenu, { type: "toggle" }), closedMenu);
});

test("messageMenu: open menu ignores pointer movement (other messages, the gap, leaving)", () => {
  assert.equal(step(opened, { type: "hover", anchor: a1 }), opened);
  assert.equal(step(opened, { type: "hover", anchor: a2 }), opened);
  assert.equal(step(opened, { type: "leave" }), opened);
});

test("messageMenu: choosing, Escape or a click outside closes it", () => {
  assert.deepEqual(step(opened, { type: "close" }), closedMenu);
  assert.deepEqual(step(shown, { type: "close" }), closedMenu);
  assert.equal(step(closedMenu, { type: "close" }), closedMenu);
});

test("messageMenu: a tap elsewhere closes, then the button moves to the tapped message", () => {
  const s = step(step(opened, { type: "close" }), { type: "hover", anchor: a2 });
  assert.deepEqual(s, { at: a2, open: false });
});

test("messageMenu: scrolling moves an open menu with its message, hides it otherwise", () => {
  const moved = { ...a1, top: 40 };
  assert.deepEqual(step(opened, { type: "scroll", anchor: moved }), { at: moved, open: true });
  assert.deepEqual(step(opened, { type: "scroll", anchor: null }), closedMenu);
  assert.deepEqual(step(shown, { type: "scroll", anchor: moved }), closedMenu);
  assert.equal(step(closedMenu, { type: "scroll", anchor: null }), closedMenu);
});
