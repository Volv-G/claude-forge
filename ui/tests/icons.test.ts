import test from "node:test";
import assert from "node:assert/strict";
import { iconUrl, initialBadge, workerIconName, workerIconUrl } from "../src/util/icons.ts";

test("iconUrl is relative and sized", () => {
  assert.equal(iconUrl("prime"), "icons/prime-64.png");
  assert.equal(iconUrl("runs", 128), "icons/runs-128.png");
});

test("built-in worker types have icons", () => {
  for (const t of ["coder", "reviewer", "investigator", "designer", "design-reviewer", "auditor"]) {
    assert.equal(workerIconName(t), t);
    assert.equal(workerIconUrl(t), `icons/${t}-64.png`);
  }
});

test("custom or unknown types have no icon", () => {
  assert.equal(workerIconUrl(undefined), null);
  assert.equal(workerIconUrl(null), null);
  assert.equal(workerIconUrl(""), null);
  assert.equal(workerIconUrl("my-custom"), null);
});

test("initialBadge", () => {
  assert.equal(initialBadge("builder"), "B");
  assert.equal(initialBadge("  x"), "X");
  assert.equal(initialBadge(""), "?");
});
