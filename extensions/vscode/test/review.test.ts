import test from "node:test";
import assert from "node:assert/strict";
import {
  changeTriples,
  commentThreads,
  decisionReply,
  decisionsOf,
  diffOpen,
  formatComment,
  gitDirOf,
  parseReviewPath,
  placement,
  readMarker,
  reviewKey,
  reviewUri,
  threadTarget,
  type MarkerFs,
  type Probe,
} from "../src/review";
import type { ChangedFile, Review, ReviewComment, ReviewDetail } from "../src/types";

const INSTANCE = "f0rge-1d";
const BASE = "b".repeat(40);

function review(over: Partial<ReviewDetail> = {}): ReviewDetail {
  return {
    id: "R3",
    project: "demo",
    run_id: "run-1",
    round: 1,
    title: "Add retries",
    summary: "",
    subject: { kind: "change", workspace: "C:/wt/coder-x", worktree: "coder/x", branch: "coder/x", base_commit: BASE, tree: "t" },
    policy: { policy: "always", source: { kind: "default" } },
    feedback_open: true,
    merges: false,
    status: "open",
    comments: [],
    options: ["Approve", "Request changes"],
    files: [],
    rounds: [],
    local_path: "C:/wt/coder-x",
    forge_instance: INSTANCE,
    ...over,
  };
}

const ok = (value: string) => ({ ok: true as const, value });
const good: Probe = { exists: true, marker: ok(`${INSTANCE}\n`), branch: ok("coder/x"), mergeBase: ok(BASE) };

test("reviewKey and diffOpen: only open reviews not seen before", () => {
  const a = review({ id: "R1" });
  const b = review({ id: "R2" });
  const other = review({ id: "R1", project: "other" });
  const closed = review({ id: "R4", status: "approved" });
  assert.equal(reviewKey(a), "demo/R1");
  assert.deepEqual(
    diffOpen([a], [a, b, other, closed]).map(reviewKey),
    ["demo/R2", "other/R1"],
  );
  assert.deepEqual(diffOpen(["demo/R2", "other/R1"], [b, other]), []);
  assert.deepEqual(diffOpen([], []), []);
});

test("placement: local only when the marker, the branch and the merge-base all match", () => {
  assert.deepEqual(placement(review(), good), { kind: "local", root: "C:/wt/coder-x" });
  const detached = review({ subject: { kind: "change", workspace: "C:/w", base_commit: BASE, tree: "t" } });
  assert.equal(placement(detached, { ...good, branch: ok("HEAD") }).kind, "local", "no branch: a detached HEAD");
  const p = placement(detached, good);
  assert.equal(p.kind === "remote" && p.reason, "the checkout is on branch coder/x, the review is about a detached HEAD");
});

test("placement: remote for anything that isn't this very checkout, with the reason and hint", () => {
  const cases: [string, Probe, string, string | undefined][] = [
    ["no such path", { exists: false, marker: { ok: false, error: "missing", code: "ENOENT" } }, "the checkout is not on this machine", undefined],
    ["another Forge (different marker)", { ...good, marker: ok("someone-else") }, "this folder is another Forge's checkout (a different marker)", undefined],
    ["a different branch", { ...good, branch: ok("main") }, "the checkout is on branch main, the review is about branch coder/x", undefined],
    ["a different merge-base", { ...good, mergeBase: ok("c".repeat(40)) }, "the checkout's merge-base differs from the review's base commit", undefined],
    [
      "a missing marker",
      { exists: true, marker: { ok: false, error: "ENOENT: no such file", code: "ENOENT" } },
      "this folder has no Forge marker: another clone at the same path",
      undefined,
    ],
    [
      "an unreadable marker",
      { exists: true, marker: { ok: false, error: "EACCES: permission denied, open 'C:/wt/.git/forge-instance'", code: "EACCES" } },
      "cannot read the checkout as this user (forge-instance: permission denied)",
      "review R3 shown read-only: cannot read the checkout as this user (forge-instance: permission denied)",
    ],
    [
      "dubious ownership",
      {
        ...good,
        branch: { ok: false, error: "fatal: detected dubious ownership in repository at 'C:/wt/coder-x'\nTo add an exception …", code: "128" },
        mergeBase: undefined,
      },
      "cannot read the checkout as this user (git: dubious ownership)",
      "review R3 shown read-only: cannot read the checkout as this user (git: dubious ownership)",
    ],
    [
      "git missing",
      { ...good, branch: { ok: false, error: "spawn git ENOENT", code: "ENOENT" }, mergeBase: undefined },
      "cannot read the checkout as this user (git not found)",
      "review R3 shown read-only: cannot read the checkout as this user (git not found)",
    ],
    [
      "an unknown base commit",
      { ...good, mergeBase: { ok: false, error: `fatal: Not a valid commit name ${BASE}`, code: "128" } },
      "the checkout has no common history with the review's base commit",
      undefined,
    ],
  ];
  for (const [name, probe, reason, hint] of cases) {
    const p = placement(review(), probe);
    assert.equal(p.kind, "remote", name);
    if (p.kind !== "remote") continue;
    assert.equal(p.reason, reason, name);
    assert.equal(p.hint, hint, name);
  }
});

test("placement of a document: the marker decides (no branch or merge-base)", () => {
  const doc = review({ subject: { kind: "document", workspace: "C:/work/demo", path: "docs/design.md", snapshot: "R3.md" }, local_path: "C:/work/demo/docs/design.md" });
  assert.deepEqual(placement(doc, { exists: true, marker: ok(INSTANCE) }), { kind: "local", root: "C:/work/demo" });
  assert.equal(placement(doc, { exists: true, marker: ok("other") }).kind, "remote");
});

function fakeFs(files: Record<string, string>, dirs: string[], denied: string[] = []): MarkerFs {
  const fail = (path: string, code: string) => Object.assign(new Error(`${code}: ${path}`), { code });
  return {
    kind(path) {
      if (denied.includes(path)) throw fail(path, "EACCES");
      if (dirs.includes(path)) return "dir";
      if (path in files) return "file";
      throw fail(path, "ENOENT");
    },
    readText(path) {
      if (denied.includes(path)) throw fail(path, "EACCES");
      if (path in files) return files[path];
      throw fail(path, "ENOENT");
    },
  };
}

test("marker lookup: .git as a directory", () => {
  const fs = fakeFs({ "C:/work/demo/.git/forge-instance": `${INSTANCE}\r\n` }, ["C:/work/demo/.git"]);
  assert.deepEqual(gitDirOf("C:\\work\\demo\\", fs), ok("C:/work/demo/.git"));
  assert.deepEqual(readMarker("C:/work/demo", fs), ok(INSTANCE));
});

test("marker lookup: .git as a gitdir: file (absolute and relative)", () => {
  const abs = fakeFs(
    { "C:/wt/x/.git": "gitdir: C:/work/demo/.git/worktrees/x\n", "C:/work/demo/.git/worktrees/x/forge-instance": INSTANCE },
    [],
  );
  assert.deepEqual(readMarker("C:/wt/x", abs), ok(INSTANCE));
  const rel = fakeFs({ "/srv/wt/x/.git": "gitdir: ../../repo/.git/worktrees/x\n", "/srv/repo/.git/worktrees/x/forge-instance": INSTANCE }, []);
  assert.deepEqual(gitDirOf("/srv/wt/x", rel), ok("/srv/repo/.git/worktrees/x"));
  assert.deepEqual(readMarker("/srv/wt/x", rel), ok(INSTANCE));
});

test("marker lookup: missing and unreadable markers", () => {
  const missing = readMarker("C:/work/demo", fakeFs({}, ["C:/work/demo/.git"]));
  assert.equal(!missing.ok && missing.code, "ENOENT");
  const noRepo = readMarker("C:/work/plain", fakeFs({}, []));
  assert.equal(!noRepo.ok && noRepo.code, "ENOENT");
  const denied = readMarker("C:/work/demo", fakeFs({}, ["C:/work/demo/.git"], ["C:/work/demo/.git/forge-instance"]));
  assert.equal(!denied.ok && denied.code, "EACCES");
  assert.equal(placement(review(), { exists: true, marker: denied }).kind, "remote");
});

const file = (path: string, status: ChangedFile["status"], over: Partial<ChangedFile> = {}): ChangedFile => ({
  path,
  status,
  binary: false,
  additions: 1,
  deletions: 0,
  symlink: false,
  ...over,
});

test("review URIs round-trip", () => {
  const u = reviewUri({ project: "demo", rid: "R3", side: "base", path: "src/a b#.ts", empty: true });
  assert.equal(u, "forge-review:/demo/R3/base/src/a%20b%23.ts?empty");
  assert.deepEqual(parseReviewPath("/demo/R3/base/src/a b#.ts", "empty"), { project: "demo", rid: "R3", side: "base", path: "src/a b#.ts", empty: true });
  assert.equal(parseReviewPath("/demo/R3/other/x"), undefined);
});

test("change triples: added, deleted, renamed, symlink, binary; local head", () => {
  const files = [
    file("src/new.ts", "A"),
    file("src/gone.ts", "D"),
    file("src/to.ts", "R", { old_path: "src/from.ts" }),
    file("link", "M", { symlink: true }),
    file("logo.png", "M", { binary: true }),
  ];
  const remote = changeTriples("demo", "R3", files);
  assert.deepEqual(
    remote.map((t) => [t.path, t.original, t.modified]),
    [
      ["src/new.ts", "forge-review:/demo/R3/base/src/new.ts?empty", "forge-review:/demo/R3/head/src/new.ts"],
      ["src/gone.ts", "forge-review:/demo/R3/base/src/gone.ts", "forge-review:/demo/R3/head/src/gone.ts?empty"],
      ["src/to.ts", "forge-review:/demo/R3/base/src/from.ts", "forge-review:/demo/R3/head/src/to.ts"],
      ["link", "forge-review:/demo/R3/base/link", "forge-review:/demo/R3/head/link"],
    ],
  );
  assert.ok(remote.every((t) => t.resource === t.modified));
  const local = changeTriples("demo", "R3", files, (p) => `file:///C:/wt/x/${p}`);
  assert.deepEqual(
    local.map((t) => t.modified),
    ["file:///C:/wt/x/src/new.ts", "forge-review:/demo/R3/head/src/gone.ts?empty", "file:///C:/wt/x/src/to.ts", "forge-review:/demo/R3/head/link"],
    "deleted files and symlinks never use the local file",
  );
});

const comment = (id: string, path: string, line: number, author = "vlad", round = 1, side: "head" | "base" = "head"): ReviewComment => ({
  id,
  path,
  line,
  side,
  body: `body ${id}`,
  author,
  created_at: "2026-12-01T10:00:00Z",
  round,
});

test("comment formatting", () => {
  const v = formatComment(comment("C1", "a.ts", 3), { user: "vlad", editable: true });
  assert.deepEqual([v.id, v.body, v.author, v.mine, v.label], ["C1", "body C1", "vlad", true, undefined]);
  assert.equal(v.timestamp?.toISOString(), "2026-12-01T10:00:00.000Z");
  assert.equal(formatComment(comment("C1", "a.ts", 3, "ann"), { user: "vlad", editable: true }).mine, false, "someone else's");
  assert.equal(formatComment(comment("C1", "a.ts", 3), { user: "vlad", editable: false }).mine, false, "a closed review");
  assert.equal(formatComment({ ...comment("C1", "a.ts", 3), created_at: "x" }, { editable: true }).timestamp, undefined);
});

test("comment threads: grouped by line and side, earlier rounds labelled and collapsed", () => {
  const r = review({
    id: "R5",
    round: 2,
    comments: [comment("C3", "a.ts", 3, "vlad", 2), comment("C4", "a.ts", 3, "ann", 2), comment("C5", "a.ts", 3, "vlad", 2, "base"), comment("C6", "", 1)],
    rounds: [
      { id: "R3", round: 1, status: "changes_requested", comments: [comment("C1", "a.ts", 3)], decided_by: "vlad" },
      { id: "R5", round: 2, status: "open", comments: [] },
    ],
  });
  const ts = commentThreads(r, "vlad");
  assert.deepEqual(
    ts.map((t) => [t.path, t.line, t.side, t.round, t.label, t.collapsed, t.canReply, t.comments.map((c) => `${c.id}${c.mine ? "*" : ""}`)]),
    [
      ["a.ts", 3, "head", 1, "R3 round 1", true, false, ["C1"]],
      ["a.ts", 3, "head", 2, undefined, false, true, ["C3*", "C4"]],
      ["a.ts", 3, "base", 2, undefined, false, true, ["C5*"]],
    ],
  );
  assert.ok(commentThreads({ ...r, status: "approved" }).every((t) => !t.canReply && t.comments.every((c) => !c.mine)));
});

test("mapping threads to {path, line, side}", () => {
  assert.deepEqual(threadTarget({ ref: { project: "demo", rid: "R3", side: "head", path: "src/a.ts" } }, 4), { path: "src/a.ts", line: 5, side: "head" });
  assert.deepEqual(threadTarget({ ref: { project: "demo", rid: "R3", side: "base", path: "src/old.ts" } }, 0), { path: "src/old.ts", line: 1, side: "base" });
  assert.deepEqual(threadTarget({ ref: { project: "demo", rid: "R3", side: "doc", path: "2/design.md" } }, 9, { docPath: "docs/design.md" }), {
    path: "docs/design.md",
    line: 10,
    side: "head",
  });
  assert.deepEqual(threadTarget({ fsPath: "c:\\WT\\x\\src\\a.ts" }, 2, { localRoot: "C:/wt/x" }), { path: "src/a.ts", line: 3, side: "head" });
  assert.equal(threadTarget({ fsPath: "C:\\elsewhere\\a.ts" }, 2, { localRoot: "C:/wt/x" }), undefined);
  assert.deepEqual(threadTarget({ fsPath: "C:\\work\\demo\\docs\\design.md" }, 0, { localRoot: "C:/work/demo", docPath: "docs/design.md" }), {
    path: "docs/design.md",
    line: 1,
    side: "head",
  });
});

test("decisions follow the options; replies", () => {
  const base: Review = review();
  assert.deepEqual(decisionsOf(base), [
    { decision: "approve", label: "Approve" },
    { decision: "request_changes", label: "Request changes" },
  ]);
  const merging = review({
    merges: true,
    feedback_open: false,
    policy: { policy: "until_waived", source: { kind: "backlog", id: "main" } },
    options: ["Approve (merges)", "Approve — no more reviews for backlog `main`", "Give up"],
  });
  assert.deepEqual(decisionsOf(merging), [
    { decision: "approve", label: "Approve (merges)" },
    { decision: "approve_forward", label: "Approve — no more reviews for backlog `main`" },
    { decision: "give_up", label: "Give up" },
  ]);
  const streamed = { ...merging, options: undefined };
  assert.deepEqual(
    decisionsOf(streamed).map((d) => d.label),
    ["Approve (merges)", "Approve going forward", "Give up"],
    "without options (from the stream)",
  );
  assert.deepEqual(decisionsOf(review({ status: "approved" })), []);
  assert.equal(decisionReply({ review: review({ status: "changes_requested" }), converted: "tree_changed" }), "Your edits were sent back for review, build and tests");
  assert.equal(decisionReply({ review: review({ status: "approved" }) }), "Review R3: approved.");
});
