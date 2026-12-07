import test from "node:test";
import assert from "node:assert/strict";
import {
  blockedLabel,
  instanceLive,
  instanceStatusLabel,
  linkInstanceUrl,
  ownerLabel,
  shotCaption,
  shotLink,
  shotSize,
  shotTargetLabel,
  shotsOfExec,
} from "../src/util/screenshots.ts";
import type { ShotMeta } from "../src/api/types/screenshots.ts";

const shot: ShotMeta = {
  id: "s1",
  created_at: "2026-12-07T10:00:00Z",
  by: "agent:coder",
  scope: "run:r1",
  target: { route: "#/runs/r1" },
  width: 1280,
  height: 1600,
  bytes: 181234,
};

test("captions, sizes and blocked counts", () => {
  assert.equal(shotTargetLabel({ route: "#/x" }), "#/x");
  assert.equal(shotTargetLabel({ instance: "ai-1", path: "/login" }), "ai-1/login");
  assert.equal(shotCaption(shot), "#/runs/r1");
  assert.equal(shotCaption({ ...shot, title: "  Roles  " }), "Roles");
  assert.equal(shotCaption({ ...shot, title: "  " }), "#/runs/r1");
  assert.equal(shotSize(shot), "1280×1600 · 177 KB");
  assert.equal(shotSize({ width: 1, height: 1, bytes: 10 }), "1×1 · 1 KB");
  assert.equal(blockedLabel(shot), "");
  assert.equal(blockedLabel({ blocked: ["https://a"] }), "1 request blocked");
  assert.equal(blockedLabel({ blocked: ["https://a", "https://b"] }), "2 requests blocked");
  assert.equal(shotLink("http://127.0.0.1:7300/", "api/runs/r1/screenshots/s1.png"), "http://127.0.0.1:7300/api/runs/r1/screenshots/s1.png");
});

test("instance labels", () => {
  assert.equal(instanceStatusLabel({ status: "ready" }), "ready");
  assert.equal(instanceStatusLabel({ status: "stopped", reason: "the agent's turn ended" }), "stopped (the agent's turn ended)");
  assert.equal(instanceStatusLabel({ status: "starting" }), "starting…");
  assert.ok(instanceLive({ status: "seeding" }));
  assert.ok(!instanceLive({ status: "failed" }));
  assert.equal(ownerLabel({ kind: "exec", run_id: "r1", exec_id: "code#1" }), "r1 / code#1");
  assert.equal(ownerLabel({ kind: "chat", chat_id: "demo", turn: 1 }), "Prime");
  assert.equal(ownerLabel({ kind: "rest", username: "alice" }), "alice");
  assert.ok(linkInstanceUrl("127.0.0.1:7300"));
  assert.ok(linkInstanceUrl("localhost"));
  assert.ok(!linkInstanceUrl("forge.example.com"));
});

test("an execution's screenshots, oldest first", () => {
  const item = (id: string, exec: string, at: string) => ({ url: `u/${id}`, shot: { ...shot, id, exec_id: exec, created_at: at } });
  const list = [item("c", "code#2", "2026-12-07T10:02:00Z"), item("b", "review#1", "2026-12-07T10:01:00Z"), item("a", "code#2", "2026-12-07T10:00:00Z")];
  assert.deepEqual(shotsOfExec(list, "code#2").map((i) => i.shot.id), ["a", "c"]);
  assert.deepEqual(shotsOfExec(list, "nope"), []);
});
