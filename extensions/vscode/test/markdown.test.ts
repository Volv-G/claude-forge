import test from "node:test";
import assert from "node:assert/strict";
import { escapeHtml, renderInline, renderMarkdown } from "../src/markdown";

test("HTML is always escaped", () => {
  const html = renderMarkdown('<script>alert(1)</script> <img src=x onerror="a()"> **<b>x</b>**');
  assert.ok(!html.includes("<script>") && !html.includes("<img") && !html.includes("<b>"), html);
  assert.ok(html.includes("&lt;script&gt;") && html.includes("<strong>&lt;b&gt;x&lt;/b&gt;</strong>"), html);
  assert.equal(escapeHtml(`"'&`), "&quot;&#39;&amp;");
});

test("links are only http(s), as data attributes", () => {
  const html = renderInline("[docs](https://example.com/a?b=1&c=2) [bad](javascript:alert(1)) see https://x.org/y.");
  assert.ok(html.includes('<a class="ext" href="#" data-href="https://example.com/a?b=1&amp;c=2">docs</a>'), html);
  assert.ok(!html.includes('data-href="javascript'), html);
  assert.ok(html.includes('data-href="https://x.org/y">https://x.org/y</a>.'), html);
  assert.ok(!/ href="(?!#)/.test(html), "no live hrefs");
});

test("code spans, emphasis, and references (also inside code spans)", () => {
  const html = renderInline("Use `retry()` in **src/retry.rs:12-20** or `src/a.rs:3`, not *this* or snake_case_name.");
  assert.ok(html.includes("<code>retry()</code>"), html);
  assert.ok(html.includes('<a class="ref" href="#" data-path="src/retry.rs" data-line="12" data-end="20">src/retry.rs:12-20</a>'), html);
  assert.ok(html.includes('<a class="ref" href="#" data-path="src/a.rs" data-line="3"><code>src/a.rs:3</code></a>'), html);
  assert.ok(html.includes("<em>this</em>") && html.includes("snake_case_name"), html);
  const abs = renderInline("C:/work/demo/src/x.rs:4", { root: "C:/work/demo" });
  assert.ok(abs.includes('data-path="src/x.rs"'), abs);
});

test("blocks: fences (escaped, longer fences), headings, lists, quotes, paragraphs", () => {
  const md = [
    "# Title",
    "",
    "Some text",
    "next line",
    "",
    "````rust",
    "let s = \"```\"; // <tag>",
    "````",
    "",
    "- one",
    "- two `x`",
    "",
    "1. first",
    "2. second",
    "",
    "> quoted",
    "",
    "---",
  ].join("\n");
  const html = renderMarkdown(md);
  assert.ok(html.includes("<h3>Title</h3>"), html);
  assert.ok(html.includes("<p>Some text<br>next line</p>"), html);
  assert.ok(html.includes('<pre><code class="lang-rust">let s = &quot;```&quot;; // &lt;tag&gt;</code></pre>'), html);
  assert.ok(html.includes("<ul><li>one</li><li>two <code>x</code></li></ul>"), html);
  assert.ok(html.includes("<ol><li>first</li><li>second</li></ol>"), html);
  assert.ok(html.includes("<blockquote><p>quoted</p></blockquote>"), html);
  assert.ok(html.includes("<hr>"), html);
});

test("an unclosed fence runs to the end", () => {
  assert.equal(renderMarkdown("```\ncode <x>"), "<pre><code>code &lt;x&gt;</code></pre>");
});
