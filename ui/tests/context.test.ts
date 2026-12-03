import test from "node:test";
import assert from "node:assert/strict";
import { contextLabel, fmtTokens } from "../src/util/context.ts";

test("token counts are abbreviated", () => {
  assert.equal(fmtTokens(512), "512");
  assert.equal(fmtTokens(1234), "1.2k");
  assert.equal(fmtTokens(10_000), "10k");
  assert.equal(fmtTokens(85_400), "85k");
  assert.equal(fmtTokens(250_000), "250k");
  assert.equal(fmtTokens(1_100_000), "1.1M");
});

test("the context label is absent when unknown and hints when large", () => {
  assert.equal(contextLabel(undefined), null);
  assert.equal(contextLabel(0), null);
  assert.deepEqual(contextLabel(40_000), { text: "≈40k ctx", hint: false });
  assert.equal(contextLabel(180_000)?.hint, true);
});
