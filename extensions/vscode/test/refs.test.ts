import test from "node:test";
import assert from "node:assert/strict";
import { findRefs, splitRefs, toRelative } from "../src/refs";

const refs = (text: string, root?: string) => findRefs(text, root).map((r) => [r.path, r.line, r.endLine ?? null]);

test("relative references with lines, ranges and #L anchors", () => {
  assert.deepEqual(refs("see src/retry.rs:12 and src/retry.rs:12-20, also lib/a.ts#L5-L9 or b.py#L3."), [
    ["src/retry.rs", 12, null],
    ["src/retry.rs", 12, 20],
    ["lib/a.ts", 5, 9],
    ["b.py", 3, null],
  ]);
  assert.deepEqual(refs("(Cargo.toml:4) ./x/y.go:10:5"), [
    ["Cargo.toml", 4, null],
    ["x/y.go", 10, null],
  ]);
});

test("absolute paths under the root become relative; others stay text", () => {
  const root = "C:/work/demo-app";
  assert.deepEqual(refs("in C:\\Work\\Demo-App\\src\\main.rs:7 and C:/elsewhere/x.rs:1", root), [["src/main.rs", 7, null]]);
  assert.deepEqual(refs("/srv/app/src/a.rs:3-4", "/srv/app"), [["src/a.rs", 3, 4]]);
  assert.deepEqual(refs("/srv/app/src/a.rs:3"), [], "absolute without a root");
  assert.equal(toRelative("/srv/App/a.rs", "/srv/app"), null, "unix paths are case-sensitive");
});

test("no false positives: URLs, times, versions, hosts with ports", () => {
  assert.deepEqual(refs("https://github.com/org/repo/blob/main/src/a.rs#L12"), []);
  assert.deepEqual(refs("at 12:30 we met; v1.2:3; example.com:8080 and localhost:7390"), []);
  assert.deepEqual(refs("a.rs:12abc"), []);
  assert.deepEqual(refs("ssh git@example.com:22"), []);
});

test("split keeps the text around the references", () => {
  const parts = splitRefs("a src/x.rs:1 b");
  assert.equal(parts.length, 3);
  assert.equal(parts[0], "a ");
  assert.equal(parts[2], " b");
  assert.equal(typeof parts[1], "object");
});
