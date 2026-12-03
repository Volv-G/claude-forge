import test from "node:test";
import assert from "node:assert/strict";
import { latestGuard } from "../src/util/latest.ts";
import { parseMobileView, parsePanelWidth } from "../src/util/panel.ts";

test("latestGuard: only the newest request is current", () => {
  const g = latestGuard();
  const a = g.next();
  assert.equal(a(), true);
  const b = g.next();
  assert.equal(a(), false);
  assert.equal(b(), true);
  g.cancel();
  assert.equal(b(), false);
});

test("stored mobile view and panel width", () => {
  assert.equal(parseMobileView("project"), "project");
  assert.equal(parseMobileView("chat"), "chat");
  assert.equal(parseMobileView(null), "chat");
  assert.equal(parseMobileView("junk"), "chat");
  assert.equal(parsePanelWidth("420"), 420);
  assert.equal(parsePanelWidth(null), null);
  assert.equal(parsePanelWidth("0"), null);
  assert.equal(parsePanelWidth("-5"), null);
  assert.equal(parsePanelWidth("abc"), null);
});
