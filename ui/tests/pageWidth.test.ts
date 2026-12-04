import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

test("interactive page shell uses the full width (no max-width / centering on #root)", () => {
  const html = readFileSync(new URL("../../crates/forge-server/src/page.html", import.meta.url), "utf8");
  const rule = html.match(/#root\s*\{[^}]*\}/)?.[0] ?? "";
  assert.match(rule, /padding/);
  assert.doesNotMatch(rule, /max-width|margin/);
});
