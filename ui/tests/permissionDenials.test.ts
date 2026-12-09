import test from "node:test";
import assert from "node:assert/strict";
import { allowActions, isBroadRule } from "../src/util/permissionDenials.ts";

const agent = { worker: "coder", denied_rules: ["Write", "Bash(mkdir:*)"] };

test("allowActions: one button per suggested rule, naming the role", () => {
  const a = allowActions(agent, true);
  assert.deepEqual(a.map((x) => x.rule), ["Write", "Bash(mkdir:*)"]);
  assert.equal(a[0].label, "Allow Write for role coder");
});

test("allowActions: nothing without control, role or suggestions", () => {
  assert.deepEqual(allowActions(agent, false), []);
  assert.deepEqual(allowActions({ denied_rules: ["Write"] }, true), []);
  assert.deepEqual(allowActions({ worker: "coder" }, true), []);
  assert.deepEqual(allowActions(undefined, true), []);
});

test("allowActions: never offers broad rules", () => {
  assert.deepEqual(allowActions({ worker: "coder", denied_rules: ["Bash", "Bash(*)", "bypassPermissions", "Write"] }, true).map((x) => x.rule), ["Write"]);
});

test("isBroadRule flags bare and wildcard Bash and permission modes, accepts narrow rules", () => {
  for (const r of ["", "Bash", "bash", "Bash(*)", "Bash(:*)", "Bash(**)", "Bash( *)", "bypassPermissions", "*"]) assert.ok(isBroadRule(r), r);
  for (const r of ["Write", "Edit", "Bash(git:*)", "Bash(git status)", "mcp__forge-human__patch_page_state"]) assert.ok(!isBroadRule(r), r);
});
