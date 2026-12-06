// Human reviews (pure, no `vscode`): which reviews are new, whether the reviewed checkout is
// on this machine (local) or only reachable through Forge (remote), the documents of a change
// review, comment threads, and the decisions a review offers. `reviews.ts` wires it to VS Code.

import type { ChangedFile, Decision, Review, ReviewComment, ReviewDetail, ReviewRound } from "./types";

/** The URI scheme of the read-only review documents (`TextDocumentContentProvider`). */
export const REVIEW_SCHEME = "forge-review";

/** Name of the marker file Forge writes into the reviewed checkout's git directory. */
export const MARKER_FILE = "forge-instance";

/** A review's identity across projects: `<project>/<id>` (ids are per project). */
export function reviewKey(r: { project?: string | null; id: string }): string {
  return `${r.project ?? ""}/${r.id}`;
}

/** The open reviews of `next` that `prev` (earlier keys, or reviews) didn't have. */
export function diffOpen(prev: Iterable<string | Review>, next: Review[]): Review[] {
  const known = new Set<string>();
  for (const p of prev) known.add(typeof p === "string" ? p : reviewKey(p));
  return next.filter((r) => r.status === "open" && !known.has(reviewKey(r)));
}

/** "R3 round 2" (round 1: "R3"). */
export function reviewLabel(r: { id: string; round: number }): string {
  return r.round > 1 ? `${r.id} round ${r.round}` : r.id;
}

// ---- local or remote -------------------------------------------------------------------------

/** The outcome of reading a file or running git: the text, or why not. */
export type Read = { ok: true; value: string } | { ok: false; error: string; code?: string };

/** What the extension found about a review's checkout on this machine (gathered in `git.ts`). */
export interface Probe {
  /** Does the checkout (and, for a document, the file) exist? */
  exists: boolean;
  /** `<git dir>/forge-instance`. */
  marker: Read;
  /** `git rev-parse --abbrev-ref HEAD` ("HEAD" when detached); change reviews only. */
  branch?: Read;
  /** `git merge-base HEAD <base_commit>`; change reviews only. */
  mergeBase?: Read;
}

export type Placement =
  | { kind: "local"; root: string }
  | {
      kind: "remote";
      /** Why the review is shown read-only through Forge. */
      reason: string;
      /** One line for the output channel when the probe failed for another reason than "not this checkout". */
      hint?: string;
    };

/** The checkout of a review: the change's work tree, or the workspace a document lives in. */
export function checkoutOf(r: Pick<ReviewDetail, "subject">): string {
  return r.subject.workspace;
}

const NOT_FOUND = new Set(["ENOENT", "ENOTDIR"]);
const DENIED = new Set(["EACCES", "EPERM"]);

/** Why git failed, when the cause is this machine or account (ownership, permission, no git), not the checkout. */
export function gitProblem(r: Read): string | undefined {
  if (r.ok) return undefined;
  const e = r.error.toLowerCase();
  if (r.code === "ENOENT" || e.includes("spawn git enoent") || e.includes("not recognized as an internal")) return "git not found";
  if (e.includes("dubious ownership") || e.includes("safe.directory")) return "git: dubious ownership";
  if (e.includes("permission denied") || (r.code !== undefined && DENIED.has(r.code))) return "git: permission denied";
  if (e.includes("not a git repository")) return undefined;
  if (e.includes("not a valid") || e.includes("unknown revision") || e.includes("bad revision") || e.includes("no merge base")) return undefined;
  if (r.code === "1" && !e.trim()) return undefined; // merge-base without a common ancestor
  return `git: ${r.error.split("\n")[0].replace(/^(fatal|error): /, "").trim()}`;
}

/**
 * Local only when the checkout exists, its marker is this review's Forge, it is on the review's
 * branch (detached HEAD when the review has none) and its merge-base with HEAD is the review's
 * `base_commit`. Anything else is remote: a same-path checkout of another Forge, another clone,
 * another branch, or a checkout this account can't read.
 */
export function placement(review: Pick<ReviewDetail, "id" | "round" | "subject" | "forge_instance">, probe: Probe): Placement {
  const label = reviewLabel(review);
  const cannot = (why: string): Placement => ({
    kind: "remote",
    reason: `cannot read the checkout as this user (${why})`,
    hint: `review ${label} shown read-only: cannot read the checkout as this user (${why})`,
  });
  if (!probe.exists) return { kind: "remote", reason: "the checkout is not on this machine" };
  const m = probe.marker;
  if (!m.ok) {
    if (m.code !== undefined && DENIED.has(m.code)) return cannot(`${MARKER_FILE}: permission denied`);
    if (m.code === undefined || !NOT_FOUND.has(m.code)) return cannot(`${MARKER_FILE}: ${m.error}`);
    return { kind: "remote", reason: "this folder has no Forge marker: another clone at the same path" };
  }
  if (m.value.trim() !== review.forge_instance) {
    return { kind: "remote", reason: "this folder is another Forge's checkout (a different marker)" };
  }
  const s = review.subject;
  if (s.kind === "change") {
    const b = probe.branch ?? { ok: false, error: "not probed" };
    if (!b.ok) {
      const p = gitProblem(b);
      return p ? cannot(p) : { kind: "remote", reason: `git cannot read the checkout: ${b.error.split("\n")[0]}` };
    }
    const want = s.branch || "HEAD";
    const have = b.value.trim();
    if (have !== want) {
      const desc = (x: string) => (x === "HEAD" ? "a detached HEAD" : `branch ${x}`);
      return { kind: "remote", reason: `the checkout is on ${desc(have)}, the review is about ${desc(want)}` };
    }
    const mb = probe.mergeBase ?? { ok: false, error: "not probed" };
    if (!mb.ok) {
      const p = gitProblem(mb);
      return p ? cannot(p) : { kind: "remote", reason: "the checkout has no common history with the review's base commit" };
    }
    if (mb.value.trim() !== s.base_commit) return { kind: "remote", reason: "the checkout's merge-base differs from the review's base commit" };
  }
  return { kind: "local", root: checkoutOf(review) };
}

// ---- the marker ------------------------------------------------------------------------------

/** The file system calls the marker lookup needs (Node's `fs` in the extension, fakes in tests). */
export interface MarkerFs {
  /** "dir", "file", or throws (with `code`, e.g. ENOENT or EACCES). */
  kind(path: string): "dir" | "file" | "other";
  readText(path: string): string;
}

function slash(p: string): string {
  return p.replace(/\\/g, "/").replace(/\/+$/, "");
}

function isAbsolute(p: string): boolean {
  return /^([a-zA-Z]:)?[\\/]/.test(p) || /^[a-zA-Z]:$/.test(p);
}

/** Collapse `.` and `..` segments (keeps a leading drive or `/`). */
function normalize(p: string): string {
  const parts = slash(p).split("/");
  const out: string[] = [];
  for (const x of parts) {
    if (x === ".") continue;
    if (x === ".." && out.length > 1 && out[out.length - 1] !== "..") out.pop();
    else out.push(x);
  }
  return out.join("/");
}

function errorOf(e: unknown): { error: string; code?: string } {
  const code = (e as { code?: unknown })?.code;
  return { error: e instanceof Error ? e.message : String(e), code: typeof code === "string" ? code : undefined };
}

/**
 * The checkout's own git directory, without running git: `<checkout>/.git` when that is a
 * directory; when it is a file (a linked worktree), the path on its `gitdir:` line.
 */
export function gitDirOf(checkout: string, fs: MarkerFs): Read {
  const dotGit = `${slash(checkout)}/.git`;
  try {
    const k = fs.kind(dotGit);
    if (k === "dir") return { ok: true, value: dotGit };
    if (k !== "file") return { ok: false, error: `${dotGit} is neither a directory nor a file`, code: "ENOENT" };
    const line = fs
      .readText(dotGit)
      .split(/\r?\n/)
      .find((l) => l.startsWith("gitdir:"));
    if (!line) return { ok: false, error: `${dotGit} has no gitdir: line`, code: "ENOENT" };
    const dir = line.slice("gitdir:".length).trim();
    return { ok: true, value: normalize(isAbsolute(dir) ? dir : `${slash(checkout)}/${dir}`) };
  } catch (e) {
    return { ok: false, ...errorOf(e) };
  }
}

/** The content of `<git dir>/forge-instance` (trimmed), or why it can't be read. */
export function readMarker(checkout: string, fs: MarkerFs): Read {
  const dir = gitDirOf(checkout, fs);
  if (!dir.ok) return dir;
  try {
    return { ok: true, value: fs.readText(`${dir.value}/${MARKER_FILE}`).trim() };
  } catch (e) {
    return { ok: false, ...errorOf(e) };
  }
}

// ---- documents of a review -------------------------------------------------------------------

export type ReviewSide = "base" | "head" | "doc";

export interface ReviewRef {
  project: string;
  rid: string;
  side: ReviewSide;
  /** base/head: the file's path; doc: `<round>/<name>`. */
  path: string;
  /** The side doesn't exist (base of an added file, head of a deleted one): empty content. */
  empty?: boolean;
}

function encodePath(p: string): string {
  return p
    .split("/")
    .map((x) => encodeURIComponent(x))
    .join("/");
}

/** `forge-review:/<project>/<rid>/<side>/<path>` (`?empty` for a side that doesn't exist). */
export function reviewUri(ref: ReviewRef): string {
  return `${REVIEW_SCHEME}:/${encodeURIComponent(ref.project)}/${encodeURIComponent(ref.rid)}/${ref.side}/${encodePath(ref.path)}${ref.empty ? "?empty" : ""}`;
}

/** The inverse of `reviewUri` (from a URI's decoded `path` and `query`); undefined for other paths. */
export function parseReviewPath(path: string, query = ""): ReviewRef | undefined {
  const m = /^\/([^/]+)\/([^/]+)\/(base|head|doc)\/(.+)$/.exec(path);
  if (!m) return undefined;
  const ref: ReviewRef = { project: m[1], rid: m[2], side: m[3] as ReviewSide, path: m[4] };
  if (query.split("&").includes("empty")) ref.empty = true;
  return ref;
}

/** One entry of `vscode.changes`: the resource (its label), the original and the modified side. */
export interface ChangeTriple {
  path: string;
  resource: string;
  original: string;
  modified: string;
}

/**
 * The resources of a change review for `vscode.changes` (binary files left out: see `binaryFiles`).
 * Base: the read-only `forge-review` document (the old path of a rename); head: `localUri(path)`
 * when the checkout is local, else `forge-review` too. An added file has an empty base and a
 * deleted file an empty head; a symlink shows its link text on both sides (never a local file,
 * which would show the target).
 */
export function changeTriples(project: string, rid: string, files: ChangedFile[], localUri?: (path: string) => string): ChangeTriple[] {
  return files
    .filter((f) => !f.binary)
    .map((f) => {
      const original = reviewUri({ project, rid, side: "base", path: f.old_path || f.path, empty: f.status === "A" });
      const deleted = f.status === "D";
      const modified =
        localUri && !deleted && !f.symlink ? localUri(f.path) : reviewUri({ project, rid, side: "head", path: f.path, empty: deleted });
      return { path: f.path, resource: modified, original, modified };
    });
}

export function binaryFiles(files: ChangedFile[]): ChangedFile[] {
  return files.filter((f) => f.binary);
}

/** "M src/a.rs (+3 -1)", "R old → new". */
export function fileLabel(f: ChangedFile): string {
  const name = f.status === "R" && f.old_path ? `${f.old_path} → ${f.path}` : f.path;
  const extra = [f.binary ? "binary" : `+${f.additions} -${f.deletions}`, f.symlink ? "symlink" : ""].filter(Boolean).join(", ");
  return `${f.status} ${name} (${extra})`;
}

/** The snapshots a design review shows: one (round 1) or the previous and this round's. */
export function documentRounds(r: Pick<ReviewDetail, "round" | "rounds">): { previous?: number; current: number } {
  const earlier = r.rounds.map((x) => x.round).filter((n) => n < r.round);
  return earlier.length ? { previous: Math.max(...earlier), current: r.round } : { current: r.round };
}

/** The file name a document review's comments use (its path, or the snapshot's name). */
export function documentPath(r: Pick<ReviewDetail, "subject" | "id">): string {
  if (r.subject.kind !== "document") return "";
  return r.subject.path || r.subject.snapshot || `${r.id}.md`;
}

// ---- comments --------------------------------------------------------------------------------

/** A comment as VS Code shows it. */
export interface CommentView {
  id: string;
  body: string;
  author: string;
  /** "R3 round 1" for a comment of an earlier round, else none. */
  label?: string;
  timestamp?: Date;
  /** Editable and deletable here (one's own comment on an open review's current round). */
  mine: boolean;
}

export function formatComment(c: ReviewComment, opts: { user?: string; editable: boolean; roundLabel?: string }): CommentView {
  const t = new Date(c.created_at);
  return {
    id: c.id,
    body: c.body,
    author: c.author || "unknown",
    label: opts.roundLabel,
    timestamp: Number.isNaN(t.getTime()) ? undefined : t,
    mine: opts.editable && (!opts.user || opts.user === c.author),
  };
}

/** Comments on one line of one side, of one round: one comment thread. */
export interface ThreadView {
  path: string;
  /** 1-based. */
  line: number;
  side: "head" | "base";
  round: number;
  /** "R3 round 1" for earlier rounds. */
  label?: string;
  /** Earlier rounds start collapsed. */
  collapsed: boolean;
  /** Replies go to the current round of an open review only. */
  canReply: boolean;
  comments: CommentView[];
}

/**
 * The comment threads of a review: its own comments (expanded, editable by their author while
 * the review is open) and those of earlier rounds of the same step (labelled, collapsed, read-only).
 * Comments without a path (about the review as a whole) are left out.
 */
export function commentThreads(r: Pick<ReviewDetail, "id" | "round" | "status" | "comments" | "rounds">, user?: string): ThreadView[] {
  const open = r.status === "open";
  const sources: { round: ReviewRound | null; comments: ReviewComment[] }[] = [
    ...r.rounds.filter((x) => x.round < r.round && x.id !== r.id).map((x) => ({ round: x, comments: x.comments })),
    { round: null, comments: r.comments },
  ];
  const out: ThreadView[] = [];
  const byKey = new Map<string, ThreadView>();
  for (const src of sources) {
    const label = src.round ? `${src.round.id} round ${src.round.round}` : undefined;
    for (const c of src.comments) {
      if (!c.path) continue;
      const side = c.side === "base" ? "base" : "head";
      const round = src.round?.round ?? r.round;
      const key = `${round}|${side}|${c.path}|${c.line}`;
      let t = byKey.get(key);
      if (!t) {
        t = { path: c.path, line: Math.max(1, c.line), side, round, label, collapsed: !!src.round, canReply: open && !src.round, comments: [] };
        byKey.set(key, t);
        out.push(t);
      }
      t.comments.push(formatComment(c, { user, editable: open && !src.round, roundLabel: label }));
    }
  }
  return out;
}

/** Where a new comment goes: a review document, or a file of the local checkout. */
export interface CommentTarget {
  path: string;
  /** 1-based. */
  line: number;
  side: "head" | "base";
}

/**
 * Map a comment thread (its document and 0-based line) to the comment's `{path, line, side}`.
 * `doc`: a `forge-review` path parsed with `parseReviewPath`, or the document's file system path
 * (`localRoot`: the local checkout; `docPath`: the comment path of a document review).
 */
export function threadTarget(
  doc: { ref?: ReviewRef; fsPath?: string },
  line0: number,
  opts: { localRoot?: string; docPath?: string } = {},
): CommentTarget | undefined {
  const line = Math.max(0, line0) + 1;
  if (doc.ref) {
    if (doc.ref.side === "doc") return opts.docPath ? { path: opts.docPath, line, side: "head" } : undefined;
    return { path: doc.ref.path, line, side: doc.ref.side };
  }
  if (!doc.fsPath || !opts.localRoot) return undefined;
  const file = slash(doc.fsPath);
  const root = slash(opts.localRoot);
  const windows = /^[a-zA-Z]:/.test(root);
  const [f, r] = windows ? [file.toLowerCase(), root.toLowerCase()] : [file, root];
  if (!f.startsWith(`${r}/`)) return undefined;
  const rel = file.slice(root.length + 1);
  if (opts.docPath !== undefined) {
    const same = windows ? rel.toLowerCase() === opts.docPath.toLowerCase() : rel === opts.docPath;
    return same ? { path: opts.docPath, line, side: "head" } : undefined;
  }
  return { path: rel, line, side: "head" };
}

// ---- decisions -------------------------------------------------------------------------------

export interface DecisionChoice {
  decision: Decision;
  label: string;
}

/**
 * The decisions an open review offers, labelled as Forge labels them (its `options`): Approve
 * (or "Approve (merges)"), "Approve — no more reviews for …" under `until_waived`, and Request
 * changes while the loop takes feedback, else Give up.
 */
export function decisionsOf(r: Pick<Review, "status" | "merges" | "feedback_open" | "policy" | "options">): DecisionChoice[] {
  if (r.status !== "open") return [];
  const opts = r.options ?? [];
  const find = (pred: (o: string) => boolean) => opts.find(pred);
  const out: DecisionChoice[] = [];
  out.push({ decision: "approve", label: find((o) => o === "Approve" || o === "Approve (merges)") ?? (r.merges ? "Approve (merges)" : "Approve") });
  const forward = find((o) => o.startsWith("Approve —"));
  if (forward || (!r.options && r.policy?.policy === "until_waived")) out.push({ decision: "approve_forward", label: forward ?? "Approve going forward" });
  if (r.feedback_open) out.push({ decision: "request_changes", label: find((o) => o === "Request changes") ?? "Request changes" });
  else out.push({ decision: "give_up", label: find((o) => o === "Give up") ?? "Give up" });
  return out;
}

const DONE: Record<string, string> = {
  approved: "approved",
  approved_forward: "approved (no more reviews going forward)",
  changes_requested: "changes requested",
  given_up: "given up",
  cancelled: "cancelled",
};

/** The message after a decision. */
export function decisionReply(result: { review: Pick<Review, "id" | "status">; converted?: string | null }): string {
  if (result.converted === "tree_changed") return "Your edits were sent back for review, build and tests";
  return `Review ${result.review.id}: ${DONE[result.review.status] ?? result.review.status}.`;
}

/** The message for a failed decision (or comment): the API's own text, which carries the hint. */
export function decisionError(e: { status: number; message: string; code?: string }): string {
  if (e.status === 409 && e.code === "not_open") return `this review was already decided (${e.message})`;
  return e.message;
}

/** One line of the status-bar quick pick: "R3 · Add retries" with the project. */
export function reviewItem(r: Review): { label: string; description: string; detail?: string } {
  return {
    label: `${reviewLabel(r)} · ${r.title}`,
    description: `${r.project_name ?? r.project ?? ""}${r.subject.kind === "document" ? " · design" : ""}`,
    detail: r.summary ? r.summary.split("\n")[0].slice(0, 200) : undefined,
  };
}
