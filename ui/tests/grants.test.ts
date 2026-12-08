import test from "node:test";
import assert from "node:assert/strict";
import {
  approvalHint,
  auditRows,
  countdown,
  durationText,
  groupGrants,
  groupKey,
  helperView,
  indicatorFor,
  recordText,
  requesterText,
  riskClass,
  shownPath,
  shownRisk,
  statusText,
} from "../src/util/grants.ts";
import type { Grant, GrantRecord, HelperStatus } from "../src/api/types/index.ts";

const grant = (over: Partial<Grant> = {}): Grant => ({
  id: "G1",
  created_at: "2026-12-08T10:00:00Z",
  requester: { kind: "prime", project: "demo" },
  access: { kind: "fs_read", path: "C:\\data\\docs" },
  reason: "read the spec",
  ttl_s: 3600,
  scope: "timed",
  risk: "normal",
  pending_until: "2026-12-08T10:30:00Z",
  status: "requested",
  wait: false,
  ...over,
});

const now = Date.parse("2026-12-08T10:10:00Z");

test("groups: pending, active, incomplete cleanups and the rest", () => {
  const g = groupGrants([
    grant({ id: "G1" }),
    grant({ id: "G2", status: "applied" }),
    grant({ id: "G3", status: "approved" }),
    grant({ id: "G4", status: "cleanup_incomplete" }),
    grant({ id: "G5", status: "denied" }),
  ]);
  assert.deepEqual(g.pending.map((x) => x.id), ["G1"]);
  assert.deepEqual(g.active.map((x) => x.id), ["G2", "G3"]);
  assert.deepEqual(g.incomplete.map((x) => x.id), ["G4"]);
  assert.deepEqual(g.recent.map((x) => x.id), ["G4", "G5"]);
});

test("the header indicator counts active grants and incomplete cleanups, and hides when there is nothing", () => {
  assert.equal(indicatorFor(null), null);
  assert.equal(indicatorFor([grant(), grant({ status: "revoked" })]), null);
  const one = indicatorFor([grant({ status: "applied" })])!;
  assert.equal(one.text, "🛡 1 grant active");
  assert.equal(one.tone, "active");
  const two = indicatorFor([grant({ status: "applied" }), grant({ status: "approved" })])!;
  assert.equal(two.text, "🛡 2 grants active");
  const both = indicatorFor([grant({ status: "applied" }), grant({ status: "cleanup_incomplete" })])!;
  assert.equal(both.text, "🛡 1 grant active · 1 cleanup incomplete");
  assert.equal(both.tone, "warn");
  assert.equal(indicatorFor([grant({ status: "cleanup_incomplete" })])!.text, "🛡 1 cleanup incomplete");
});

test("risk colours and the helper's risk wins", () => {
  assert.equal(riskClass("normal"), "risk-normal");
  assert.equal(riskClass("elevated"), "risk-elevated");
  assert.equal(riskClass("dangerous"), "risk-dangerous");
  assert.equal(shownRisk(grant({ risk: "normal", helper_risk: "dangerous" })), "dangerous");
  assert.equal(shownRisk(grant()), "normal");
});

test("the resolved path is shown when the helper reported one", () => {
  assert.equal(shownPath(grant()), "C:\\data\\docs");
  assert.equal(shownPath(grant({ resolved_path: "D:\\real\\docs" })), "D:\\real\\docs");
});

test("requesters in words", () => {
  assert.equal(requesterText({ kind: "prime", project: "demo" }), "Prime of demo");
  assert.equal(requesterText({ kind: "overseer" }), "the overseer");
  assert.equal(requesterText({ kind: "user", user: "ann" }), "the user ann");
  assert.equal(requesterText({ kind: "exec", role: "coder", run_id: "r-1", node: "build", project: "demo" }), "coder (run r-1, node build) of demo");
  assert.equal(requesterText({ kind: "exec" }), "an agent");
});

test("durations and countdowns", () => {
  assert.equal(durationText(900), "15 min");
  assert.equal(durationText(3600), "1 h");
  assert.equal(durationText(5400), "1 h 30 min");
  assert.equal(durationText(45), "45 s");
  assert.equal(countdown("2026-12-08T10:12:05Z", now), "2m 05s");
  assert.equal(countdown("2026-12-08T10:10:30Z", now), "30s");
  assert.equal(countdown("2026-12-08T11:30:00Z", now), "1h 20m");
  assert.equal(countdown("2026-12-08T10:10:00Z", now), "expired");
  assert.equal(countdown(undefined, now), "–");
});

test("status words", () => {
  assert.equal(statusText({ status: "requested" }), "waiting for approval");
  assert.equal(statusText({ status: "applied" }), "active");
  assert.equal(statusText({ status: "applied", revoke_requested: "user" }), "being revoked");
  assert.equal(statusText({ status: "cleanup_incomplete" }), "revoked, cleanup incomplete");
});

test("helper state: unpaired, retiring, connected, silent", () => {
  const h = (over: Partial<HelperStatus>): HelperStatus => ({ paired: true, connected: true, retiring: false, last_poll_at: "2026-12-08T10:09:58Z", ...over });
  assert.equal(helperView(null, now).kind, "unpaired");
  assert.equal(helperView(h({ paired: false, connected: false }), now).kind, "unpaired");
  assert.equal(helperView(h({ paired: false, connected: false, retiring: true }), now).kind, "retiring");
  assert.equal(helperView(h({}), now).kind, "connected");
  assert.equal(helperView(h({ connected: false }), now).kind, "silent");
  // The server says connected but its last poll is long ago in this browser's view: silent.
  assert.equal(helperView(h({ last_poll_at: "2026-12-08T10:05:00Z" }), now).kind, "silent");
});

test("the card offers to wait for the desktop only while the helper polls", () => {
  const ok = approvalHint({ paired: true, connected: true, retiring: false, last_poll_at: "2026-12-08T10:09:58Z" }, now);
  assert.ok(ok.canWait);
  assert.match(ok.text, /^Approve on the desktop/);
  const silent = approvalHint({ paired: true, connected: false, retiring: false, last_poll_at: null }, now);
  assert.ok(!silent.canWait);
  assert.match(silent.text, /only be denied or left to expire/);
});

const rec = (over: Partial<GrantRecord>): GrantRecord => ({ at: "2026-12-08T10:00:00Z", event: "requested", id: "G1", ...over });

test("record texts", () => {
  assert.equal(recordText(rec({ event: "approved", duration_s: 3600 })), "approved in the helper for 1 h");
  assert.equal(recordText(rec({ event: "denied", by: "ann" })), "denied by ann");
  assert.equal(recordText(rec({ event: "auto_denied", reason: "forbidden path" })), "refused without asking: forbidden path");
  assert.equal(recordText(rec({ event: "revoked", trigger: "expired" })), "access removed (expired)");
  assert.equal(recordText(rec({ event: "something_new" })), "something_new");
});

test("audit rows are joined with their grants, filtered and newest first", () => {
  const grants = [grant({ id: "G1" }), grant({ id: "G2", requester: { kind: "prime", project: "other" }, access: { kind: "fs_write", path: "C:\\work\\x" } })];
  const records = [
    rec({ at: "2026-12-08T10:00:00Z", id: "G1", event: "requested" }),
    rec({ at: "2026-12-08T10:01:00Z", id: "G2", event: "requested" }),
    rec({ at: "2026-12-08T10:02:00Z", id: "G2", event: "denied", by: "ann" }),
    rec({ at: "2026-12-08T10:03:00Z", id: undefined, event: "denylist_cleared", by: "ann" }),
  ];
  const none = { project: "", path: "", outcome: "" };
  assert.deepEqual(auditRows(records, grants, none).map((r) => r.record.event), ["denylist_cleared", "denied", "requested", "requested"]);
  assert.deepEqual(auditRows(records, grants, { ...none, project: "OTH" }).map((r) => r.record.event), ["denied", "requested"]);
  assert.deepEqual(auditRows(records, grants, { ...none, path: "docs" }).map((r) => r.grant?.id), ["G1"]);
  assert.deepEqual(auditRows(records, grants, { ...none, outcome: "denied" }).map((r) => r.path), ["C:\\work\\x"]);
});

test("a pairing key is shown in groups of eight", () => {
  assert.equal(groupKey("0123456789abcdef0123456789abcdef"), "01234567 89abcdef 01234567 89abcdef");
  assert.equal(groupKey("0123456789"), "01234567 89");
});
