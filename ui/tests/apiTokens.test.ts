import test from "node:test";
import assert from "node:assert/strict";
import { expiryLabel, initialTokensState, isExpired, tokensReducer, validTokenName } from "../src/util/apiTokens.ts";
import type { ApiTokenInfo } from "../src/api/types/index.ts";

const tok = (id: string, expires_at: string | null = null): ApiTokenInfo => ({
  id,
  name: `t-${id}`,
  prefix: "forge_pat_ab",
  created_at: "2026-12-01T10:00:00Z",
  expires_at,
  last_used_at: null,
});

test("the list loads, a created token is appended and shown once", () => {
  let s = tokensReducer(initialTokensState, { type: "loaded", tokens: [tok("a")] });
  assert.equal(s.tokens?.length, 1);
  assert.equal(s.created, null);
  s = tokensReducer(s, { type: "created", created: { token: "forge_pat_secret", info: tok("b") } });
  assert.deepEqual(
    s.tokens?.map((t) => t.id),
    ["a", "b"],
  );
  assert.equal(s.created?.token, "forge_pat_secret");
  s = tokensReducer(s, { type: "dismissCreated" });
  assert.equal(s.created, null, "the full token is gone once dismissed");
  assert.equal(s.tokens?.length, 2);
});

test("revoking removes the row, and hides the created token if it was that one", () => {
  let s = tokensReducer(initialTokensState, { type: "loaded", tokens: [tok("a")] });
  s = tokensReducer(s, { type: "created", created: { token: "forge_pat_x", info: tok("b") } });
  s = tokensReducer(s, { type: "revoked", id: "a" });
  assert.deepEqual(
    s.tokens?.map((t) => t.id),
    ["b"],
  );
  assert.ok(s.created, "another token's display stays");
  s = tokensReducer(s, { type: "revoked", id: "b" });
  assert.deepEqual(s.tokens, []);
  assert.equal(s.created, null);
});

test("errors are kept until the next success", () => {
  let s = tokensReducer(initialTokensState, { type: "error", message: "boom" });
  assert.equal(s.error, "boom");
  assert.equal(s.tokens, null);
  s = tokensReducer(s, { type: "loaded", tokens: [] });
  assert.equal(s.error, null);
});

test("expiry labels", () => {
  const now = Date.parse("2026-12-01T12:00:00Z");
  assert.equal(expiryLabel(null, now), "never");
  assert.equal(expiryLabel("2026-12-01T11:00:00Z", now), "expired");
  assert.equal(expiryLabel("2026-12-01T20:00:00Z", now), "today");
  assert.equal(expiryLabel("2026-12-02T13:00:00Z", now), "in 1 day");
  assert.equal(expiryLabel("2027-03-01T12:00:00Z", now), "in 90 days");
  assert.ok(isExpired(tok("a", "2026-12-01T11:00:00Z"), now));
  assert.ok(!isExpired(tok("a"), now));
});

test("token names", () => {
  assert.ok(validTokenName("VS Code"));
  assert.ok(!validTokenName("   "));
  assert.ok(!validTokenName("x".repeat(65)));
});
