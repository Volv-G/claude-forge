import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { userMarkdown } from "../src/util/userMarkdown.ts";

const url = (f: string) => `/img/${f}`;
const ANSWER = [
  "Long answer line one",
  "",
  "- first item",
  "- second item",
  "",
  "```powershell",
  "Get-ChildItem -Recurse | Where-Object { $_.Length -gt 1MB }",
  "```",
  "",
  "See [image-1] and [image-9].",
].join("\n");

test("an answer keeps its markdown and code fence and inlines known images", () => {
  const md = userMarkdown(ANSWER, [{ label: "image-1", file: "a.png" }], url);
  assert.ok(md.includes("- first item\n- second item"));
  assert.ok(md.includes("```powershell\nGet-ChildItem"));
  assert.ok(md.includes("![image-1](/img/a.png)"));
  assert.ok(md.includes("[image-9]"), "unknown markers stay text");
  assert.ok(!md.includes(" [image-1]"));
});

test("images the text does not mention follow it", () => {
  const md = userMarkdown("plain", [{ label: "image-2", file: "b.png" }], url);
  assert.equal(md, "plain\n\n![image-2](/img/b.png)");
  assert.equal(userMarkdown("plain", [], url), "plain");
});

test("question entries render answers through the shared UserText and Markdown", () => {
  const entry = readFileSync(new URL("../src/components/QuestionEntry.tsx", import.meta.url), "utf8");
  assert.match(entry, /<UserText text=\{entry\.answer\}/);
  assert.match(entry, /SentFileChips/);
  assert.ok(!/\{entry\.answer\}\s*$/m.test(entry), "no raw answer text");
  const user = readFileSync(new URL("../src/components/UserText.tsx", import.meta.url), "utf8");
  assert.match(user, /<Markdown className="md-user"/);
});

test("the markdown container wraps long lines and keeps code blocks scrollable", () => {
  const css = readFileSync(new URL("../src/chat.css", import.meta.url), "utf8");
  assert.match(css, /\.md \{[^}]*overflow-wrap: anywhere/);
  assert.match(css, /\.md pre \{[^}]*white-space: pre/);
});
