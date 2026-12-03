import test from "node:test";
import assert from "node:assert/strict";
import { clampPanelWidth, defaultPanelWidth } from "../src/util/panel.ts";

test("panel width bounds", () => {
  assert.equal(clampPanelWidth(100, 1600), 280);
  assert.equal(clampPanelWidth(5000, 1600), 960);
  assert.equal(clampPanelWidth(5000, 1000), 600);
  assert.equal(defaultPanelWidth(1600), 416);
  assert.equal(defaultPanelWidth(1100), 320);
});
