import test from "node:test";
import assert from "node:assert/strict";
import type { PinView } from "../src/api/types";
import { messageOf, pinnedMessages, resolveFocus } from "../src/util/messages.ts";

const e = (seq: number, kind: string) => ({ seq, kind });
const entries = [e(1, "user_message"), e(2, "tool_use"), e(3, "tool_result"), e(4, "agent_text"), e(5, "agent_result"), e(6, "notice")];

test("a message link leads to the message, or the nearest bubble for other rows", () => {
  assert.deepEqual(resolveFocus(entries, 1), { status: "found", seq: 1 });
  assert.deepEqual(resolveFocus(entries, 6), { status: "found", seq: 6 });
  assert.deepEqual(resolveFocus(entries, 2), { status: "found", seq: 4 }); // a tool row: the next bubble
  assert.deepEqual(resolveFocus(entries, 5), { status: "found", seq: 6 });
  assert.deepEqual(resolveFocus([e(1, "user_message"), e(2, "tool_use")], 2), { status: "found", seq: 1 }); // none after: the one before
  assert.deepEqual(resolveFocus(entries, 42), { status: "missing" });
  assert.deepEqual(resolveFocus([], 1), { status: "missing" });
  assert.deepEqual(resolveFocus([e(1, "tool_use")], 1), { status: "missing" });
});

test("messageOf finds the element and seq", () => {
  Object.defineProperty(globalThis, "Element", { value: class {}, configurable: true });
  const mk = (o: object) => Object.assign(new (globalThis as unknown as { Element: new () => object }).Element(), o);
  const bubble = mk({ closest: () => bubble, getAttribute: () => "12", parentElement: null });
  assert.equal(messageOf(bubble as unknown as Node)?.seq, 12);
  const plain = mk({ closest: () => null, getAttribute: () => null, parentElement: null });
  assert.equal(messageOf(plain as unknown as Node), null);
  assert.equal(messageOf(null), null);
  const bad = mk({ closest: () => bad, getAttribute: () => "x", parentElement: null });
  assert.equal(messageOf(bad as unknown as Node), null);
});

test("pinned messages of one chat", () => {
  const pin = (id: string, chat: string, seq: number, missing = false) =>
    ({ id, target: { kind: "chat_message", chat, seq }, missing, title: "", labels: [] }) as unknown as PinView;
  const m = pinnedMessages([pin("a", "p", 3), pin("b", "other", 4), pin("c", "p", 5, true), { id: "d", target: { kind: "run", run_id: "r" }, missing: false } as unknown as PinView], "p");
  assert.deepEqual([...m.keys()], [3]);
  assert.equal(m.get(3)?.id, "a");
});
