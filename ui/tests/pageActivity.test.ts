import test from "node:test";
import assert from "node:assert/strict";
import { agentText, ago, applyActivity, emptyActivity, eventRows, noteSent, overallStatus, phase, type Delivery } from "../src/pages-runtime/activity.ts";
import { sendEvent } from "../src/pages-runtime/validate.ts";

const d = (over: Partial<Delivery>): Delivery => ({ id: "e1", type: "page.question", target: "prime", status: "sent", how: null, sent: "2026-01-01T00:00:00Z", updated: "2026-01-01T00:00:00Z", ...over });

test("agent status text", () => {
  assert.equal(agentText({ target: "prime", state: "working", queued: 0 }), "Prime · working");
  assert.equal(agentText({ target: "prime", state: "idle", queued: 0 }), "Prime · idle");
  assert.equal(agentText({ target: "prime", state: "idle", queued: 2 }), "Prime · idle · queued (2)");
  assert.equal(agentText({ target: "worker:coder@coder/x", state: "working", queued: 0 }), "coder (coder/x) · working");
});

test("activity snapshot, agent updates and delivery lifecycle", () => {
  let a = applyActivity(emptyActivity, "activity", { agents: [{ target: "prime", state: "idle", queued: 0 }], deliveries: [] });
  assert.equal(a.agents[0].state, "idle");
  a = noteSent(a, "e1", "page.question", 1000);
  assert.deepEqual(phase(a, "e1"), { status: "sent", text: "sent" });
  assert.equal(phase(a, null).text, "sending…");
  a = applyActivity(a, "delivery", d({ status: "sent" }));
  a = applyActivity(a, "delivery", d({ status: "delivered", how: "queued" }));
  assert.equal(phase(a, "e1").text, "delivered to Prime (queued)");
  a = applyActivity(a, "delivery", d({ status: "working", how: "queued" }));
  assert.equal(phase(a, "e1").text, "Prime is working");
  a = applyActivity(a, "agents", { agents: [{ target: "prime", state: "working", queued: 1 }] });
  assert.equal(agentText(a.agents[0]), "Prime · working · queued (1)");
  a = applyActivity(a, "delivery", d({ status: "done" }));
  assert.equal(a.deliveries.length, 1, "records are replaced, not duplicated");
  assert.equal(phase(a, "e1").status, "done");
  a = applyActivity(a, "delivery", d({ status: "failed", id: "e2" }));
  assert.equal(phase(a, "e2").text, "Prime failed");
});

test("state and source updates set the last update time; junk is ignored", () => {
  let a = applyActivity(emptyActivity, "state", {}, 5000);
  assert.equal(a.lastUpdate, 5000);
  assert.equal(applyActivity(a, "delivery", { nope: 1 }), a);
  assert.equal(applyActivity(a, "whatever", {}), a);
  assert.equal(ago(5000, 8000), "3 s ago");
  assert.equal(ago(5000, 5100), "just now");
  assert.equal(ago(0, 125000), "2 min ago");
});

test("overall status over several targets and recent rows", () => {
  assert.equal(overallStatus([]), "sent");
  assert.equal(overallStatus([d({ status: "done" }), d({ target: "worker:coder", status: "working" })]), "working");
  assert.equal(overallStatus([d({ status: "done" }), d({ target: "worker:coder", status: "done" })]), "done");
  assert.equal(overallStatus([d({ status: "done" }), d({ target: "worker:coder", status: "failed" })]), "failed");
  let a = noteSent(emptyActivity, "x", "page.click", 1000); // no targets: stays "sent"
  a = applyActivity(a, "delivery", d({ id: "y", sent: new Date(5000).toISOString(), status: "working" }));
  const rows = eventRows(a, 10);
  assert.deepEqual(rows.map((r) => [r.id, r.status]), [["y", "working"], ["x", "sent"]]);
  for (let i = 0; i < 30; i++) a = noteSent(a, `n${i}`, "page.click", 10000 + i);
  assert.equal(eventRows(a, 10).length, 10);
});

test("sendEvent returns the event id or the server's error", async () => {
  const ok = (async () => new Response(JSON.stringify({ ok: true, id: "ev-9" }), { status: 202 })) as unknown as typeof fetch;
  assert.deepEqual(await sendEvent(ok, "u", { type: "page.x" }), { id: "ev-9" });
  const limited = (async () => new Response(JSON.stringify({ error: "too many events" }), { status: 429 })) as unknown as typeof fetch;
  assert.deepEqual(await sendEvent(limited, "u", {}), { error: "too many events", status: 429 });
  const down = (async () => {
    throw new Error("offline");
  }) as unknown as typeof fetch;
  assert.deepEqual(await sendEvent(down, "u", {}), { error: "offline" });
});

import { inAppPageRoute } from "../src/util/pageLinks.ts";

test("share links on this origin open the in-app page route", () => {
  const o = "https://host.example";
  const base = "https://host.example/forge/";
  assert.equal(inAppPageRoute("https://host.example/forge/p/demo/home/abc_DEF-1", o, base), "#/projects/demo/pages/home");
  assert.equal(inAppPageRoute("/forge/p/demo/home/abc", o, base), "#/projects/demo/pages/home");
  assert.equal(inAppPageRoute("https://evil.example/p/demo/home/abc", o, base), null);
  assert.equal(inAppPageRoute("https://host.example/forge/docs", o, base), null);
  assert.equal(inAppPageRoute(undefined, o, base), null);
});
