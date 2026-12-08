import test from "node:test";
import assert from "node:assert/strict";
import { compactScript, parseAnsi, stripAnsi } from "../src/util/logText.ts";

test("ANSI colour codes become spans, other escapes vanish", () => {
  const spans = parseAnsi("\u001b[31merror\u001b[0m: \u001b[1;32mok\u001b[0m\u001b[2K plain");
  assert.deepEqual(spans, [
    { text: "error", cls: "ansi-red" },
    { text: ": " },
    { text: "ok", cls: "ansi-green", bold: true },
    { text: " plain" },
  ]);
  assert.equal(stripAnsi("\u001b[1;33mwarn\u001b[0m \u001b]0;title\u0007x"), "warn x");
  assert.deepEqual(parseAnsi("no codes"), [{ text: "no codes" }]);
  assert.equal(parseAnsi("\u001b[38;5;200mpink\u001b[0m")[0].text, "pink");
});

test("a multi-line script is shown as its first line with the full text kept", () => {
  const one = compactScript('$ echo "hi"');
  assert.deepEqual(one, { head: '$ echo "hi"' });
  const full = '$ bash -c "set -e\necho one\necho two"';
  const c = compactScript(full);
  assert.equal(c.head, '$ bash -c "set -e …');
  assert.equal(c.full, full);
  const long = compactScript("$ " + "x".repeat(500));
  assert.ok(long.head.length < 170 && long.full);
});
