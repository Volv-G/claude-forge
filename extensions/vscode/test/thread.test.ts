import test from "node:test";
import assert from "node:assert/strict";
import { MAX_ENTRIES, ThreadStore, buildItems, itemHtml, questionsByLine } from "../src/thread";
import type { CodeContext, LogEntry } from "../src/types";

const ctx = (path: string, start = 12, end = 20, code = "retry();"): CodeContext => ({
  source: "vscode",
  path,
  ranges: [{ start_line: start, end_line: end, code }],
  branch: "main",
  commit: "1a2b3c4d5e",
});
let seq = 0;
const e = (kind: string, extra: Partial<LogEntry> = {}): LogEntry => ({ seq: ++seq, ts: "2026-12-01T10:00:00Z", kind, ...extra });

test("the store takes a snapshot, appends entries, ignores duplicates and keeps the last 300", () => {
  const s = new ThreadStore();
  s.snapshot({ seq: 2, entries: [{ seq: 1, ts: "", kind: "notice" }, { seq: 2, ts: "", kind: "agent_text", text: "a" }], status: { busy: true, queued: 0 } });
  assert.equal(s.status.busy, true);
  assert.equal(s.event({ type: "entry", entry: { seq: 3, ts: "", kind: "agent_text", text: "b" } }), true);
  assert.equal(s.event({ type: "entry", entry: { seq: 2, ts: "", kind: "agent_text", text: "a2" } }), true, "replaced");
  assert.equal(s.entries.length, 3);
  assert.equal(s.entries[1].text, "a2");
  assert.equal(s.event({ type: "status", status: { busy: false, queued: 0 } }), true);
  assert.equal(s.event({ type: "run" }), false);
  for (let i = 4; i < 400; i++) s.event({ type: "entry", entry: { seq: i, ts: "", kind: "notice" } });
  assert.equal(s.entries.length, MAX_ENTRIES);
  assert.equal(s.entries[s.entries.length - 1].seq, 399);
});

test("items: user messages, Prime's texts, notices; tool calls left out; the VS Code filter", () => {
  const entries = [
    e("user_message", { author: "ann", text: "plain question" }),
    e("agent_text", { text: "plain answer" }),
    e("tool_use", { name: "Read" }),
    e("notice", { text: "run finished\nmore", level: "success" }),
    e("user_message", { author: "ann", text: "Why?", context: ctx("src/retry.rs") }),
    e("agent_text", { text: "Because." }),
    e("agent_text", { text: "  " }),
  ];
  const all = buildItems(entries, false);
  assert.deepEqual(
    all.map((i) => i.type),
    ["user", "prime", "notice", "user", "prime"],
  );
  assert.equal(all[2].type === "notice" && all[2].text, "run finished");
  const only = buildItems(entries, true);
  assert.deepEqual(
    only.map((i) => (i.type === "notice" ? "notice" : i.text)),
    ["Why?", "Because."],
  );
});

test("HTML: quote cards and the question are escaped; references are links; Open in Forge per message", () => {
  const [user, prime] = buildItems(
    [e("user_message", { author: "<ann>", text: "is <this> safe?", context: { ...ctx("src/a.rs", 3, 3, "x < y && z"), dirty: true } }), e("agent_text", { text: "Look at C:/work/demo/src/b.rs:9" })],
    false,
  );
  const u = itemHtml(user, "C:/work/demo");
  assert.ok(u.includes("&lt;ann&gt;") && u.includes("is &lt;this&gt; safe?") && u.includes("x &lt; y &amp;&amp; z"), u);
  assert.ok(u.includes('data-path="src/a.rs" data-line="3">src/a.rs:3</a>'), u);
  assert.ok(u.includes("main @ 1a2b3c4 · uncommitted changes"), u);
  assert.ok(u.includes(`class="open-forge" href="#" data-seq="${user.seq}"`), u);
  const p = itemHtml(prime, "C:/work/demo");
  assert.ok(p.includes('data-path="src/b.rs" data-line="9"'), p);
});

test("questions per file and line for CodeLens", () => {
  const entries = [
    e("user_message", { context: ctx("src/a.rs", 12, 20) }),
    e("user_message", { context: ctx("src/a.rs", 12, 14) }),
    e("user_message", { context: ctx("src/a.rs", 40, 41) }),
    e("user_message", { context: ctx("src/b.rs", 1, 1) }),
    e("user_message", { text: "no context" }),
  ];
  const q = questionsByLine(entries, "src/a.rs");
  assert.deepEqual([...q.keys()].sort((a, b) => a - b), [12, 40]);
  assert.equal(q.get(12)!.length, 2);
});
