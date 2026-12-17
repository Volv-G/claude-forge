import test from "node:test";
import assert from "node:assert/strict";
import { CHAT_WINDOW, CHAT_WINDOW_STEP, windowStart } from "../src/util/chatWindow.ts";
import { createBatcher } from "../src/util/eventBatcher.ts";
import { countRender, enableRenderCount, renderCounts } from "../src/util/renderCount.ts";
import { chatInitial, chatReducer } from "../src/util/chatReducer.ts";
import { overseerInitial, overseerReducer } from "../src/util/overseer.ts";
import type { ChatEvent, LogEntry } from "../src/api/types.ts";

const notice = (seq: number): LogEntry => ({ kind: "notice", seq, ts: "2026-01-01T00:00:00Z", level: "info", text: `n${seq}`, run_id: "r1" }) as LogEntry;
const history = (n: number) => Array.from({ length: n }, (_, i) => notice(i + 1));
const entryEvent = (e: LogEntry): ChatEvent => ({ type: "entry", entry: e }) as ChatEvent;

test("a long history shows only the latest window", () => {
  const entries = history(2000);
  assert.equal(windowStart(entries, CHAT_WINDOW), 2000 - CHAT_WINDOW);
  assert.equal(windowStart(history(50), CHAT_WINDOW), 0);
});

test("Load earlier widens the window by a step and ends at the first entry", () => {
  const entries = history(450);
  let limit = CHAT_WINDOW;
  let start = windowStart(entries, limit);
  assert.equal(start, 250);
  limit = entries.length - start + CHAT_WINDOW_STEP;
  start = windowStart(entries, limit);
  assert.equal(start, 50);
  limit = entries.length - start + CHAT_WINDOW_STEP;
  assert.equal(windowStart(entries, limit), 0);
});

test("a link to an old message extends the window back to it", () => {
  const entries = history(1000);
  assert.equal(windowStart(entries, CHAT_WINDOW, 10), 9);
  assert.equal(windowStart(entries, CHAT_WINDOW, 900), 800);
  assert.equal(windowStart(entries, CHAT_WINDOW, 99999), 800);
});

test("a new entry keeps every other row's entry object (so memoized rows do not render)", () => {
  const entries = history(2000);
  const before = chatReducer({ ...chatInitial, entries }, { type: "event", event: entryEvent(notice(2001)) });
  assert.equal(before.entries.length, 2001);
  for (let i = 0; i < 2000; i++) assert.equal(before.entries[i], entries[i]);
  const o = overseerReducer({ ...overseerInitial, entries }, { type: "chat", event: entryEvent(notice(2001)) });
  for (let i = 0; i < 2000; i++) assert.equal(o.entries[i], entries[i]);
  assert.equal(o.cards, overseerInitial.cards);
});

test("a status event leaves the entries array alone", () => {
  const entries = history(10);
  const s = { ...chatInitial, entries };
  const next = chatReducer(s, { type: "event", event: { type: "status", status: null } as unknown as ChatEvent });
  assert.equal(next.entries, entries);
});

test("a burst of events is delivered once, in order", () => {
  const timers: (() => void)[] = [];
  const delivered: number[][] = [];
  const b = createBatcher<number>((items) => delivered.push(items), 250, { set: (fn) => timers.push(fn) - 1, clear: (id) => void (timers[id as number] = () => {}) });
  for (let i = 0; i < 100; i++) b.push(i);
  assert.equal(delivered.length, 0);
  assert.equal(timers.length, 1);
  timers[0]();
  assert.equal(delivered.length, 1);
  assert.deepEqual(delivered[0], Array.from({ length: 100 }, (_, i) => i));
  b.push(100);
  assert.equal(timers.length, 2);
});

test("flush delivers at once and cancel drops what is queued", () => {
  const delivered: number[][] = [];
  const timers: (() => void)[] = [];
  const b = createBatcher<number>((items) => delivered.push(items), 250, { set: (fn) => timers.push(fn) - 1, clear: (id) => void (timers[id as number] = () => {}) });
  b.push(1);
  b.push(2);
  b.flush();
  assert.deepEqual(delivered, [[1, 2]]);
  timers[0]();
  assert.equal(delivered.length, 1);
  b.push(3);
  b.cancel();
  timers[1]();
  b.flush();
  assert.equal(delivered.length, 1);
});

test("the render counter counts only when enabled", () => {
  enableRenderCount(false);
  countRender("Row");
  enableRenderCount(true);
  assert.deepEqual(renderCounts(), {});
  countRender("Row");
  countRender("Row");
  assert.equal(renderCounts().Row, 2);
  enableRenderCount(false);
});
