import test from "node:test";
import assert from "node:assert/strict";
import { applyOps, getPath } from "../src/pages-runtime/patch.ts";
import { buildEmit, pageEventType, validEventType } from "../src/pages-runtime/validate.ts";
import { compilePage, loadPage } from "../src/pages-runtime/compile.ts";

test("set / append / merge / remove (same cases as the Rust tests)", () => {
  let s: any = applyOps({}, [
    { op: "set", path: "answers.q1", value: "hi" },
    { op: "append", path: "items", value: "a" },
    { op: "append", path: "items", value: "b" },
  ]);
  assert.deepEqual(s, { answers: { q1: "hi" }, items: ["a", "b"] });
  s = applyOps(s, [
    { op: "merge", path: "answers", value: { q2: "yo", n: { x: 1 } } },
    { op: "merge", path: "answers", value: { n: { y: 2 } } },
  ]);
  assert.deepEqual(s.answers, { q1: "hi", q2: "yo", n: { x: 1, y: 2 } });
  s = applyOps(s, [{ op: "remove", path: "items.0" }, { op: "remove", path: "answers.q1" }, { op: "remove", path: "nope.x" }]);
  assert.deepEqual(s, { answers: { q2: "yo", n: { x: 1, y: 2 } }, items: ["b"] });
  s = applyOps(s, [{ op: "set", path: "items.1", value: "c" }, { op: "set", path: "items.0", value: "z" }]);
  assert.deepEqual(s.items, ["z", "c"]);
  assert.deepEqual(applyOps(s, [{ op: "set", path: "", value: { fresh: true } }]), { fresh: true });
});

test("ops are atomic and validated; input is not mutated", () => {
  const s = { a: 1 };
  assert.throws(() => applyOps(s, [{ op: "set", path: "b", value: 2 }, { op: "append", path: "a", value: 3 }]), /not an array/);
  assert.deepEqual(s, { a: 1 });
  assert.throws(() => applyOps(s, [{ op: "bogus", path: "a" }]));
  assert.throws(() => applyOps(s, [{ op: "set", path: "a" }]), /needs a `value`/);
  assert.throws(() => applyOps(s, [{ op: "set", path: "__proto__.x", value: 1 }]));
  assert.throws(() => applyOps(s, [{ op: "set", path: "", value: 5 }]));
  assert.throws(() => applyOps(s, [{ op: "merge", path: "a", value: { x: 1 } }]));
  assert.equal(({} as any).x, undefined);
});

test("getPath reads nested values", () => {
  const s = { a: { b: [10, { c: 3 }] } };
  assert.equal(getPath(s, "a.b.1.c"), 3);
  assert.equal(getPath(s, ""), s);
  assert.equal(getPath(s, "a.x"), undefined);
  assert.equal(getPath(s, "a.b.9"), undefined);
});

test("event types are prefixed and validated", () => {
  assert.equal(pageEventType("click"), "page.click");
  assert.equal(pageEventType("page.submit"), "page.submit");
  assert.throws(() => pageEventType("Bad Type"));
  assert.ok(validEventType("a.b"));
  assert.ok(!validEventType("nodots"));
  assert.ok(!validEventType("a.".repeat(40) + "b"));
});

test("emit enforces allowed targets and the data limit", () => {
  const allowed = ["prime", "worker:coder"];
  assert.deepEqual(buildEmit("go", { a: 1 }, undefined, allowed), { type: "page.go", data: { a: 1 } });
  assert.deepEqual(buildEmit("go", undefined, { targets: ["prime"] }, allowed), { type: "page.go", data: null, targets: ["prime"] });
  assert.throws(() => buildEmit("go", 1, { targets: ["worker:other"] }, allowed), /not allowed/);
  assert.throws(() => buildEmit("go", "x".repeat(17 * 1024), undefined, allowed), /too large/);
});

test("pages compile and may only import react and forge", () => {
  const forge = { emit: () => "emitted" };
  const React = { createElement: (t: unknown, p: unknown, ...c: unknown[]) => ({ t, p, c }) };
  const src = `import { emit } from "forge";\nimport * as R from "react";\ntype P = { n: number };\nexport default function Page(): any { const p: P = { n: 1 }; return <b id="x">{emit() + p.n}</b>; }`;
  const Page = loadPage(compilePage(src), { react: React, forge }, React) as () => any;
  const el = Page();
  assert.equal(el.t, "b");
  assert.deepEqual(el.c, ["emitted1"]);
  assert.throws(() => loadPage(compilePage(`import fs from "fs"; export default function Page(){ return fs; }`), { react: React, forge }, React), /only import/);
  assert.throws(() => loadPage(compilePage(`export const x = 1;`), { react: React, forge }, React), /export default/);
  assert.throws(() => compilePage(`export default function Page( {`));
});
