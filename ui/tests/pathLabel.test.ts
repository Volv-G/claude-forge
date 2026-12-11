import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { pathSegments, splitPath } from "../src/util/paths.ts";

const LONG = "C:\\Users\\someone\\GitHub\\example-project\\data\\very-long-folder-name\\credentials-token.json";
const src = (p: string) => readFileSync(new URL(p, import.meta.url), "utf8");

test("splitPath: file name and dimmed folder", () => {
  assert.deepEqual(splitPath(LONG), { dir: "C:\\Users\\someone\\GitHub\\example-project\\data\\very-long-folder-name\\", name: "credentials-token.json" });
  assert.deepEqual(splitPath("/a/b/c.txt"), { dir: "/a/b/", name: "c.txt" });
  assert.deepEqual(splitPath("C:\\data\\docs\\"), { dir: "C:\\data\\docs\\", name: "" });
  assert.deepEqual(splitPath("file.txt"), { dir: "file.txt", name: "" });
});

test("pathSegments: a break point after every separator, nothing lost", () => {
  const { dir } = splitPath(LONG);
  const segs = pathSegments(dir);
  assert.equal(segs.length, 7);
  assert.ok(segs.every((s) => /[\\/]$/.test(s)));
  assert.equal(segs.join(""), dir);
  assert.deepEqual(pathSegments("/a/b/"), ["/", "a/", "b/"]);
});

test("PathLabel renders name, dimmed folder, wbr, tooltip and copy button", () => {
  const s = src("../src/components/grants/PathLabel.tsx");
  assert.match(s, /<wbr \/>/);
  assert.match(s, /className="path-dir"/);
  assert.match(s, /className="path-name"/);
  assert.match(s, /title=\{title \?\? path\}/);
  assert.match(s, /aria-label="Copy the full path"/);
  assert.match(s, /copyText\(path\)/);
});

test("PathLabel is used by the table, the request card and the history", () => {
  for (const f of ["GrantsTable", "GrantRequestCard", "GrantAudit"]) assert.match(src(`../src/components/grants/${f}.tsx`), /<PathLabel /);
  assert.match(src("../src/components/grants/GrantsTable.tsx"), /Revoke\s/);
});

test("CSS: flexible path column, scrolling wrapper, clamp, tabular numbers, last-resort breaking", () => {
  const c = src("../src/components/grants/grants.css");
  assert.match(c, /\.grants-table-wrap\s*\{[^}]*overflow-x: auto/);
  assert.match(c, /\.grants-table \.grant-path-cell\s*\{[^}]*min-width: 220px/);
  assert.match(c, /-webkit-line-clamp: 2/);
  assert.match(c, /overflow-wrap: anywhere/);
  assert.match(c, /\.grant-countdown\s*\{[^}]*tabular-nums/);
  assert.match(c, /\.grant-revoke-cell\s*\{[^}]*sticky/);
});
