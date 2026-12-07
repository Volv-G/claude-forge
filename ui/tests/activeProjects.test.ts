import test from "node:test";
import assert from "node:assert/strict";
import { activeProjectsLabel, activityProjects, cardWork, countActiveProjects, type Activity, type ProjectWork } from "../src/util/activity.ts";
import type { OverseerCard } from "../src/api/types/index.ts";

const idle: ProjectWork = { id: "p", archived: false, paused: false, primeBusy: false, activeRuns: 0, workingWorkers: 0 };

test("counts projects with a busy Prime, active runs or working workers", () => {
  assert.equal(countActiveProjects([]), 0);
  assert.equal(countActiveProjects([idle]), 0, "idle");
  assert.equal(countActiveProjects([{ ...idle, primeBusy: true }]), 1, "Prime busy");
  assert.equal(countActiveProjects([{ ...idle, activeRuns: 2 }]), 1, "active runs");
  assert.equal(countActiveProjects([{ ...idle, workingWorkers: 1 }]), 1, "working worker");
  assert.equal(countActiveProjects([{ ...idle, primeBusy: true, activeRuns: 3, workingWorkers: 2 }]), 1, "one project counts once");
  assert.equal(countActiveProjects([{ ...idle, paused: true, primeBusy: true, activeRuns: 1 }]), 0, "paused");
  assert.equal(countActiveProjects([{ ...idle, archived: true, activeRuns: 1, workingWorkers: 1 }]), 0, "archived");
  assert.equal(
    countActiveProjects([
      { ...idle, id: "a", primeBusy: true },
      { ...idle, id: "b", activeRuns: 1 },
      { ...idle, id: "c", workingWorkers: 1 },
      { ...idle, id: "d" },
      { ...idle, id: "e", paused: true, activeRuns: 1 },
      { ...idle, id: "f", archived: true, primeBusy: true },
    ]),
    3,
  );
});

test("label is singular for one project", () => {
  assert.equal(activeProjectsLabel(1), "1 project active");
  assert.equal(activeProjectsLabel(3), "3 projects active");
});

test("activity snapshot: groups by project and skips paused and archived ones", () => {
  assert.deepEqual(activityProjects(null), []);
  const a: Activity = {
    runs: [
      { id: "r1", pipeline: "build", project: "runs" },
      { id: "r2", pipeline: "build", project: "runs" },
      { id: "r3", pipeline: "build", project: null },
      { id: "r4", pipeline: "build", project: "paused" },
      { id: "r5", pipeline: "build", project: "gone" },
    ],
    workers: [{ project: "workers", project_name: "W", worker: "coder", place: "" }],
    primes: [
      { project: "prime", project_name: "P" },
      { project: "paused", project_name: "Paused" },
    ],
    overseer: true,
    paused_projects: ["paused", "idle"],
    archived_projects: ["gone"],
  };
  const ps = activityProjects(a);
  assert.deepEqual(ps.find((p) => p.id === "runs"), { ...idle, id: "runs", activeRuns: 2 });
  assert.equal(ps.find((p) => p.id === "workers")?.workingWorkers, 1);
  assert.equal(ps.find((p) => p.id === "prime")?.primeBusy, true);
  assert.equal(ps.find((p) => p.id === "paused")?.paused, true);
  assert.equal(ps.find((p) => p.id === "gone")?.archived, true);
  assert.equal(ps.some((p) => p.id === "idle"), false, "idle projects aren't listed");
  assert.equal(countActiveProjects(ps), 3);
  // an older server without the paused/archived lists still counts what works
  assert.equal(countActiveProjects(activityProjects({ ...a, paused_projects: undefined, archived_projects: undefined })), 5);
});

test("overseer cards: a working or queued Prime and active runs count; paused, archived and idle cards don't", () => {
  const card = (over: Partial<OverseerCard> & { state?: "idle" | "working" | "queued" }): OverseerCard =>
    ({
      id: over.id ?? "p",
      archived: over.archived ?? false,
      paused: over.paused ?? false,
      prime: { state: over.state ?? "idle", busy: over.state === "working", queued: over.state === "queued" ? 1 : 0, can_edit: true },
      active_runs: over.active_runs ?? 0,
    }) as OverseerCard;
  const cards = [
    card({ id: "working", state: "working" }),
    card({ id: "queued", state: "queued" }),
    card({ id: "runs", active_runs: 1 }),
    card({ id: "idle" }),
    card({ id: "paused", paused: true, state: "working", active_runs: 1 }),
    card({ id: "archived", archived: true, active_runs: 1 }),
  ];
  assert.equal(countActiveProjects(cards.map(cardWork)), 3);
});
