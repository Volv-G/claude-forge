import test from "node:test";
import assert from "node:assert/strict";
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { InlineCode, InlineCodeView, NoInlineCopy } from "../src/components/InlineCode.ts";

test("inline code renders a copy button with aria-label Copy", () => {
  const html = renderToStaticMarkup(h(InlineCode, null, "npm test"));
  assert.match(html, /<code>npm test<\/code>/);
  assert.match(html, /<button[^>]*aria-label="Copy"/);
});

test("clicking the button copies the exact text without backticks", () => {
  const copied: string[] = [];
  const view: any = InlineCodeView({ text: "a`b", children: "a`b", state: "idle", onCopy: (t) => copied.push(t) });
  const button = view.props.children[1];
  assert.equal(button.type, "button");
  button.props.onClick();
  assert.deepEqual(copied, ["a`b"]);
});

test("done state shows Copied", () => {
  const html = renderToStaticMarkup(h(InlineCodeView, { text: "x", state: "done", onCopy: () => {} }, "x"));
  assert.match(html, /title="Copied"/);
  assert.match(html, /class="inline-code-copy done"/);
});

test("no button inside a link or fenced block (context off); class is kept", () => {
  const html = renderToStaticMarkup(h(NoInlineCopy.Provider, { value: true }, h(InlineCode, { className: "language-js" }, "x")));
  assert.equal(html, '<code class="language-js">x</code>');
});
