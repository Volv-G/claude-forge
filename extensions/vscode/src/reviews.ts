// Human reviews in VS Code (design: docs/design/human-review.md, 9.5): learn about open reviews
// (the mapped project's chat stream plus a poll of every project), notify, open a change as a
// diff or a design document as a snapshot, comment, and decide. The pure parts live in review.ts.

import * as vscode from "vscode";
import { ForgeError, type ForgeClient } from "./api";
import { probeReview } from "./git";
import {
  REVIEW_SCHEME,
  binaryFiles,
  changeTriples,
  commentThreads,
  decisionError,
  decisionReply,
  decisionsOf,
  diffOpen,
  documentPath,
  documentRounds,
  fileLabel,
  parseReviewPath,
  placement,
  reviewItem,
  reviewKey,
  reviewLabel,
  reviewUri,
  threadTarget,
  type CommentView,
  type DecisionChoice,
  type Placement,
} from "./review";
import type { ChangedFile, Decision, Review, ReviewDetail } from "./types";

/** What the manager needs from the rest of the extension. */
export interface ReviewHost {
  client(): ForgeClient | null;
  username(): string | undefined;
  /** Projects the workspace folders map to (for `forge.reviews.notify: mapped`). */
  mappedProjects(): Set<string>;
}

/** A review opened in this window: its detail, where its checkout is, its documents and threads. */
interface Opened {
  key: string;
  project: string;
  detail: ReviewDetail;
  placement: Placement;
  /** Documents (URI strings) of this review that take comments. */
  heads: Set<string>;
  threads: vscode.CommentThread[];
  /** Comment ids shown as threads (to tell whether a stream update brought new ones). */
  commentIds: Set<string>;
  /** The URI comments of a document review sit on. */
  docUri?: vscode.Uri;
}

const NOTIFIED_KEY = "forge.reviews.notified";
const MAX_NOTIFIED = 500;

function settings() {
  const c = vscode.workspace.getConfiguration("forge");
  return {
    poll: Math.max(0, c.get<number>("reviews.poll", 60) ?? 60),
    notify: c.get<"all" | "mapped" | "off">("reviews.notify", "all") ?? "all",
  };
}

class ForgeComment implements vscode.Comment {
  mode = vscode.CommentMode.Preview;
  author: vscode.CommentAuthorInformation;
  label?: string;
  timestamp?: Date;
  contextValue?: string;
  savedBody: string;

  constructor(
    readonly id: string,
    public body: string | vscode.MarkdownString,
    view: Omit<CommentView, "id" | "body">,
    public thread: vscode.CommentThread,
  ) {
    this.author = { name: view.author };
    this.label = view.label;
    this.timestamp = view.timestamp;
    this.contextValue = view.mine ? "forge-mine" : undefined;
    this.savedBody = typeof body === "string" ? body : body.value;
  }
}

function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

export class ReviewManager implements vscode.TextDocumentContentProvider, vscode.UriHandler, vscode.Disposable {
  /** Open reviews by key (the poll and the mapped project's stream). */
  private open = new Map<string, Review>();
  private notified: Set<string>;
  private readonly opened = new Map<string, Opened>();
  /** Document URI string -> review key. */
  private readonly docs = new Map<string, string>();
  private readonly status: vscode.StatusBarItem;
  private readonly comments: vscode.CommentController;
  private readonly output: vscode.OutputChannel;
  private readonly changedDoc = new vscode.EventEmitter<vscode.Uri>();
  readonly onDidChange = this.changedDoc.event;
  private timer: ReturnType<typeof setInterval> | undefined;
  /** The caller may not review (403): stop polling until the connection changes. */
  private forbidden = false;
  private readonly subs: vscode.Disposable[] = [];

  constructor(
    private readonly ctx: vscode.ExtensionContext,
    private readonly host: ReviewHost,
  ) {
    this.notified = new Set(ctx.globalState.get<string[]>(NOTIFIED_KEY, []));
    this.status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 49);
    this.status.command = "forge.reviews.show";
    this.output = vscode.window.createOutputChannel("Claude Forge");
    this.comments = vscode.comments.createCommentController("forge-review", "Forge review");
    this.comments.options = { prompt: "Comment for the review…", placeHolder: "Your comment (sent to Forge)" };
    this.comments.commentingRangeProvider = {
      provideCommentingRanges: (doc) => {
        const o = this.openedOf(doc.uri);
        if (!o || o.detail.status !== "open" || !o.heads.has(doc.uri.toString())) return [];
        return [new vscode.Range(0, 0, Math.max(0, doc.lineCount - 1), 0)];
      },
    };
  }

  dispose(): void {
    if (this.timer) clearInterval(this.timer);
    this.status.dispose();
    this.comments.dispose();
    this.output.dispose();
    this.changedDoc.dispose();
    this.subs.forEach((s) => s.dispose());
  }

  /** Commands, the content provider, the URI handler and the editor listeners. */
  register(): void {
    const cmd = (id: string, fn: (...args: never[]) => unknown) => this.subs.push(vscode.commands.registerCommand(id, fn));
    this.subs.push(
      vscode.workspace.registerTextDocumentContentProvider(REVIEW_SCHEME, this),
      vscode.window.registerUriHandler(this),
      vscode.window.onDidChangeActiveTextEditor(() => this.updateEditorContext()),
      vscode.workspace.onDidChangeConfiguration((e) => {
        if (e.affectsConfiguration("forge.reviews.poll")) this.restartPoll();
      }),
    );
    cmd("forge.reviews.show", () => this.showPick());
    cmd("forge.review.open", (arg?: unknown) => this.openCommand(arg));
    const decide = (d: Decision) => (arg?: unknown) => this.decideCommand(d, arg);
    cmd("forge.review.approve", decide("approve"));
    cmd("forge.review.approveMerges", decide("approve"));
    cmd("forge.review.approveForward", decide("approve_forward"));
    cmd("forge.review.requestChanges", decide("request_changes"));
    cmd("forge.review.giveUp", decide("give_up"));
    cmd("forge.review.createComment", (reply: vscode.CommentReply) => this.createComment(reply));
    cmd("forge.review.editComment", (c: ForgeComment) => this.setMode(c, vscode.CommentMode.Editing));
    cmd("forge.review.cancelEdit", (c: ForgeComment) => {
      c.body = c.savedBody;
      this.setMode(c, vscode.CommentMode.Preview);
    });
    cmd("forge.review.saveComment", (c: ForgeComment) => this.saveComment(c));
    cmd("forge.review.deleteComment", (c: ForgeComment) => this.deleteComment(c));
    this.render();
  }

  // ---- learning about reviews --------------------------------------------------------------

  /** The connection changed (signed in, out, another Forge): start over. */
  connectionChanged(): void {
    this.forbidden = false;
    if (!this.host.client()) this.open.clear();
    this.restartPoll();
    this.render();
  }

  private restartPoll(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = undefined;
    const { poll } = settings();
    if (!this.host.client() || poll <= 0) return;
    this.timer = setInterval(() => void this.poll(), poll * 1000);
    void this.poll();
  }

  private async poll(): Promise<void> {
    const client = this.host.client();
    if (!client || this.forbidden) return;
    try {
      const reviews = await client.openReviews();
      this.open = new Map(reviews.filter((r) => r.status === "open").map((r) => [reviewKey(r), r]));
      this.changed();
    } catch (e) {
      // Without the Prime role there is nothing to review: stay quiet. Offline: try again later.
      if (e instanceof ForgeError && (e.status === 403 || e.status === 401)) this.forbidden = true;
    }
  }

  /** The `reviews` of a chat-stream snapshot of `project`: its open reviews now. */
  fromSnapshot(project: string, reviews: Review[] | undefined): void {
    if (!reviews) return;
    for (const [k, r] of this.open) if ((r.project ?? "") === project) this.open.delete(k);
    for (const r of reviews) {
      const withProject = { ...r, project: r.project ?? project };
      if (r.status === "open") this.open.set(reviewKey(withProject), withProject);
    }
    this.changed();
  }

  /** A `review` event of `project`'s chat stream. */
  fromEvent(project: string, review: Review): void {
    const r = { ...review, project: review.project ?? project };
    const key = reviewKey(r);
    const prev = this.open.get(key);
    if (r.status === "open") this.open.set(key, { ...r, options: r.options ?? prev?.options, project_name: prev?.project_name });
    else this.open.delete(key);
    const o = this.opened.get(key);
    if (o) {
      o.detail = { ...o.detail, ...r, options: r.options ?? o.detail.options };
      const ids = new Set(r.comments.map((c) => c.id));
      const same = ids.size === o.commentIds.size && [...ids].every((id) => o.commentIds.has(id));
      if (!same || r.status !== "open") this.loadThreads(o);
    }
    this.changed();
  }

  private changed(): void {
    const list = [...this.open.values()];
    const fresh = diffOpen(this.notified, list);
    if (fresh.length) {
      for (const r of fresh) this.notified.add(reviewKey(r));
      const all = [...this.notified];
      if (all.length > MAX_NOTIFIED) this.notified = new Set(all.slice(-MAX_NOTIFIED));
      void this.ctx.globalState.update(NOTIFIED_KEY, [...this.notified]);
      const { notify } = settings();
      const mapped = this.host.mappedProjects();
      for (const r of fresh) {
        if (notify === "off" || (notify === "mapped" && !mapped.has(r.project ?? ""))) continue;
        void this.notify(r);
      }
    }
    this.render();
  }

  private render(): void {
    const n = this.open.size;
    void vscode.commands.executeCommand("setContext", "forge.reviews.any", n > 0);
    if (n === 0 || !this.host.client()) {
      this.status.hide();
    } else {
      this.status.text = `$(eye) ${n} review${n === 1 ? "" : "s"}`;
      this.status.tooltip = "Forge: open reviews waiting for you";
      this.status.show();
    }
    this.updateEditorContext();
  }

  private async notify(r: Review): Promise<void> {
    const actions = ["Open review", "Later"];
    // Offer the folder only when the checkout is this very checkout (never added on its own).
    const local = await this.localRoot(r).catch(() => undefined);
    if (local) actions.splice(1, 0, "Add worktree to workspace", "Open in new window");
    const pick = await vscode.window.showInformationMessage(`Forge: review ${reviewLabel(r)} requested — ${r.title}`, ...actions);
    if (pick === "Open review") await this.openReview(r.project ?? "", r.id);
    else if (pick === "Add worktree to workspace" && local) this.addFolder(local);
    else if (pick === "Open in new window" && local) await this.openWindow(local);
  }

  /** The local checkout of a review, if it is this machine's very checkout. */
  private async localRoot(r: Review): Promise<string | undefined> {
    const client = this.host.client();
    if (!client || !r.project) return undefined;
    const detail = await client.review(r.project, r.id);
    const p = await this.place(detail);
    return p.kind === "local" ? p.root : undefined;
  }

  private async place(detail: ReviewDetail): Promise<Placement> {
    let p: Placement;
    try {
      p = placement(detail, await probeReview(detail));
    } catch (e) {
      p = { kind: "remote", reason: errorText(e), hint: `review ${reviewLabel(detail)} shown read-only: ${errorText(e)}` };
    }
    if (p.kind === "remote" && p.hint) this.output.appendLine(p.hint);
    return p;
  }

  private addFolder(root: string): void {
    const uri = vscode.Uri.file(root);
    const folders = vscode.workspace.workspaceFolders ?? [];
    if (folders.some((f) => f.uri.fsPath.toLowerCase() === uri.fsPath.toLowerCase())) return;
    vscode.workspace.updateWorkspaceFolders(folders.length, 0, { uri });
  }

  private async openWindow(root: string): Promise<void> {
    await vscode.commands.executeCommand("vscode.openFolder", vscode.Uri.file(root), { forceNewWindow: true });
  }

  // ---- the quick pick ----------------------------------------------------------------------

  async showPick(): Promise<void> {
    if (!this.host.client()) {
      void vscode.window.showWarningMessage("Forge: sign in to see reviews.");
      return;
    }
    await this.poll();
    const list = [...this.open.values()];
    if (!list.length) {
      void vscode.window.showInformationMessage("Forge: no open reviews.");
      return;
    }
    const picked = await vscode.window.showQuickPick(
      list.map((r) => ({ ...reviewItem(r), review: r })),
      { title: "Forge: open reviews", matchOnDescription: true, matchOnDetail: true },
    );
    if (picked) await this.reviewActions(picked.review);
  }

  private async reviewActions(r: Review): Promise<void> {
    const client = this.host.client();
    if (!client || !r.project) return;
    let detail: ReviewDetail;
    try {
      detail = await client.review(r.project, r.id);
    } catch (e) {
      return this.showError(e);
    }
    const local = await this.place(detail);
    type Row = vscode.QuickPickItem & { run: () => Promise<unknown> | void };
    const rows: Row[] = [{ label: "$(diff) Open review", run: () => this.openReview(r.project!, r.id) }];
    for (const d of decisionsOf(detail)) rows.push({ label: d.label, run: () => this.decide(r.project!, r.id, d.decision) });
    if (local.kind === "local") {
      rows.push({ label: "$(root-folder) Add worktree to workspace", run: () => this.addFolder(local.root) });
      rows.push({ label: "$(empty-window) Open in new window", run: () => this.openWindow(local.root) });
    }
    rows.push({ label: "$(link-external) Open in Forge", run: () => this.openInForge(r) });
    const pick = await vscode.window.showQuickPick(rows, {
      title: `${reviewLabel(detail)} · ${detail.title}`,
      placeHolder: local.kind === "local" ? "the checkout is on this machine" : `read-only through Forge: ${local.reason}`,
    });
    await pick?.run();
  }

  private async openInForge(r: Review): Promise<void> {
    const client = this.host.client();
    if (!client || !r.project) return;
    const link = `${client.base}/#/projects/${encodeURIComponent(r.project)}/runs/${encodeURIComponent(r.run_id)}?review=${encodeURIComponent(r.id)}`;
    await vscode.env.openExternal(await vscode.env.asExternalUri(vscode.Uri.parse(link)));
  }

  // ---- the URI handler ---------------------------------------------------------------------

  /** `vscode://claude-forge.forge-vscode/review?project=<id>&review=R3`. */
  async handleUri(uri: vscode.Uri): Promise<void> {
    if (uri.path.replace(/\/+$/, "") !== "/review") return;
    const q = new URLSearchParams(uri.query);
    const project = q.get("project");
    const review = q.get("review");
    if (!project || !review) return;
    if (!this.host.client()) {
      const go = await vscode.window.showWarningMessage(`Forge: sign in to open review ${review}.`, "Sign in");
      if (go) await vscode.commands.executeCommand("forge.signIn");
      if (!this.host.client()) return;
    }
    await this.openReview(project, review);
  }

  // ---- documents ---------------------------------------------------------------------------

  async provideTextDocumentContent(uri: vscode.Uri): Promise<string> {
    const ref = parseReviewPath(uri.path, uri.query);
    const client = this.host.client();
    if (!ref || ref.empty) return "";
    if (!client) return "(Forge: not signed in)";
    try {
      if (ref.side === "doc") return await client.reviewDocument(ref.project, ref.rid, Number(ref.path.split("/")[0]) || undefined);
      return await client.reviewFile(ref.project, ref.rid, ref.path, ref.side);
    } catch (e) {
      if (e instanceof ForgeError && e.status === 415) return "(binary file: not shown)";
      return `(Forge: cannot load ${ref.path}: ${errorText(e)})`;
    }
  }

  private openedOf(uri: vscode.Uri): Opened | undefined {
    const key = this.docs.get(uri.toString());
    return key ? this.opened.get(key) : undefined;
  }

  private track(o: Opened, uri: vscode.Uri, head: boolean): void {
    this.docs.set(uri.toString(), o.key);
    if (head) o.heads.add(uri.toString());
  }

  private async openCommand(arg?: unknown): Promise<void> {
    const target = await this.target(arg);
    if (target) await this.openReview(target.project, target.rid);
  }

  /** Fetch a review, place it, load its comments and open its diff or document. */
  async openReview(project: string, rid: string): Promise<void> {
    const client = this.host.client();
    if (!client) return void vscode.window.showWarningMessage("Forge: sign in to open reviews.");
    let detail: ReviewDetail;
    try {
      detail = await client.review(project, rid);
    } catch (e) {
      return this.showError(e);
    }
    const key = reviewKey({ project, id: rid });
    const old = this.opened.get(key);
    old?.threads.forEach((t) => t.dispose());
    const o: Opened = { key, project, detail, placement: await this.place(detail), heads: new Set(), threads: [], commentIds: new Set() };
    this.opened.set(key, o);
    if (detail.subject.kind === "change") await this.openChange(o);
    else await this.openDocument(o);
    this.loadThreads(o);
    this.updateEditorContext();
  }

  private headUri(o: Opened, path: string, side: "base" | "head"): vscode.Uri {
    const f = o.detail.files.find((x) => x.path === path || (side === "base" && x.old_path === path));
    if (side === "head" && o.placement.kind === "local" && f && f.status !== "D" && !f.symlink) {
      return vscode.Uri.joinPath(vscode.Uri.file(o.placement.root), ...path.split("/"));
    }
    const basePath = side === "base" ? (f?.old_path ?? path) : path;
    const empty = !!f && ((side === "base" && f.status === "A") || (side === "head" && f.status === "D"));
    return vscode.Uri.parse(reviewUri({ project: o.project, rid: o.detail.id, side, path: basePath, empty }));
  }

  private async openChange(o: Opened): Promise<void> {
    const d = o.detail;
    const label = reviewLabel(d);
    if (d.files_error) void vscode.window.showWarningMessage(`Forge: review ${label}: ${d.files_error}`);
    const root = o.placement.kind === "local" ? o.placement.root : undefined;
    const triples = changeTriples(o.project, d.id, d.files, root ? (p) => vscode.Uri.joinPath(vscode.Uri.file(root), ...p.split("/")).toString() : undefined);
    const uris = triples.map((t) => ({ path: t.path, original: vscode.Uri.parse(t.original), modified: vscode.Uri.parse(t.modified) }));
    for (const u of uris) {
      this.track(o, u.original, false);
      this.track(o, u.modified, d.status === "open");
    }
    const binaries = binaryFiles(d.files);
    if (!uris.length && !binaries.length) return void vscode.window.showInformationMessage(`Forge: review ${label} has no changed files.`);
    const commands = await vscode.commands.getCommands(true);
    if (uris.length && commands.includes("vscode.changes")) {
      await vscode.commands.executeCommand(
        "vscode.changes",
        `Review ${label}: ${d.title}`,
        uris.map((u) => [u.modified, u.original, u.modified]),
      );
      if (binaries.length) {
        void vscode.window.showInformationMessage(`Forge: review ${label} also changes ${binaries.length} binary file(s), not shown: ${binaries.map((f) => f.path).join(", ")}`);
      }
      return;
    }
    await this.pickFile(o, d.files);
  }

  /** Without `vscode.changes`: pick a changed file and open its diff (binary files are listed only). */
  private async pickFile(o: Opened, files: ChangedFile[]): Promise<void> {
    const label = reviewLabel(o.detail);
    const picked = await vscode.window.showQuickPick(
      files.map((f) => ({ label: fileLabel(f), description: f.binary ? "binary: not opened" : undefined, file: f })),
      { title: `Review ${label}: ${o.detail.title}`, placeHolder: "Open the diff of a changed file" },
    );
    if (!picked) return;
    if (picked.file.binary) return void vscode.window.showInformationMessage(`Forge: ${picked.file.path} is a binary file and is not shown.`);
    const f = picked.file;
    await vscode.commands.executeCommand("vscode.diff", this.headUri(o, f.old_path || f.path, "base"), this.headUri(o, f.path, "head"), `${f.path} (${label})`);
  }

  private async openDocument(o: Opened): Promise<void> {
    const d = o.detail;
    const name = documentPath(d).split("/").pop() || `${d.id}.md`;
    const { previous, current } = documentRounds(d);
    const snapshot = (round: number) => vscode.Uri.parse(reviewUri({ project: o.project, rid: d.id, side: "doc", path: `${round}/${name}` }));
    const open = d.status === "open";
    if (previous === undefined) {
      // Round 1: the snapshot read-only, or the real file when this is the very checkout.
      const uri = o.placement.kind === "local" ? vscode.Uri.file(d.local_path) : snapshot(current);
      o.docUri = uri;
      this.track(o, uri, open);
      await vscode.window.showTextDocument(uri, { preview: false });
      return;
    }
    // Later rounds: what changed after the feedback.
    const before = snapshot(previous);
    const after = snapshot(current);
    o.docUri = after;
    this.track(o, before, false);
    this.track(o, after, open);
    await vscode.commands.executeCommand("vscode.diff", before, after, `${name} (${reviewLabel(d)}: round ${previous} → ${current})`);
  }

  // ---- comments ----------------------------------------------------------------------------

  private loadThreads(o: Opened): void {
    o.threads.forEach((t) => t.dispose());
    o.threads = [];
    o.commentIds = new Set(o.detail.comments.map((c) => c.id));
    const doc = o.detail.subject.kind === "document";
    for (const t of commentThreads(o.detail, this.host.username())) {
      const uri = doc ? o.docUri : this.headUri(o, t.path, t.side);
      if (!uri) continue;
      const line = t.line - 1;
      const thread = this.comments.createCommentThread(uri, new vscode.Range(line, 0, line, 0), []);
      thread.comments = t.comments.map((c) => new ForgeComment(c.id, c.body, c, thread));
      thread.label = t.label ?? reviewLabel(o.detail);
      thread.canReply = t.canReply;
      thread.collapsibleState = t.collapsed ? vscode.CommentThreadCollapsibleState.Collapsed : vscode.CommentThreadCollapsibleState.Expanded;
      thread.contextValue = this.threadContext(o.detail);
      o.threads.push(thread);
    }
  }

  /** E.g. `review:open:merges:forward:feedback` (or `:plain`, `:giveup`), for the `when` clauses of the thread title menu. */
  private threadContext(d: Review): string {
    const ds = decisionsOf(d).map((x) => x.decision);
    return ["review", d.status === "open" ? "open" : "closed", d.merges ? "merges" : "plain", ds.includes("approve_forward") ? "forward" : "", d.feedback_open ? "feedback" : "giveup"]
      .filter(Boolean)
      .join(":");
  }

  private async createComment(reply: vscode.CommentReply): Promise<void> {
    const thread = reply.thread;
    const o = this.openedOf(thread.uri);
    const client = this.host.client();
    const drop = () => {
      if (!thread.comments.length) thread.dispose();
    };
    if (!o || !client) {
      drop();
      return void vscode.window.showWarningMessage("Forge: open the review again (Forge: Open review) to comment.");
    }
    const ref = thread.uri.scheme === REVIEW_SCHEME ? parseReviewPath(thread.uri.path, thread.uri.query) : undefined;
    const doc = o.detail.subject.kind === "document";
    const target = threadTarget({ ref, fsPath: thread.uri.scheme === "file" ? thread.uri.fsPath : undefined }, thread.range.start.line, {
      localRoot: o.placement.kind === "local" ? o.placement.root : undefined,
      docPath: doc ? documentPath(o.detail) : undefined,
    });
    if (!target || !reply.text.trim()) {
      drop();
      return;
    }
    try {
      const c = await client.addReviewComment(o.project, o.detail.id, { ...target, body: reply.text });
      o.commentIds.add(c.id);
      o.detail.comments = [...o.detail.comments, c];
      const view = { author: c.author, mine: true, timestamp: new Date(c.created_at) };
      thread.comments = [...thread.comments, new ForgeComment(c.id, c.body, view, thread)];
      thread.label ??= reviewLabel(o.detail);
      thread.contextValue = this.threadContext(o.detail);
      if (!o.threads.includes(thread)) o.threads.push(thread);
    } catch (e) {
      drop();
      this.showError(e);
    }
  }

  private setMode(c: ForgeComment, mode: vscode.CommentMode): void {
    c.mode = mode;
    c.thread.comments = c.thread.comments.map((x) => x);
  }

  private async saveComment(c: ForgeComment): Promise<void> {
    const o = this.openedOf(c.thread.uri);
    const client = this.host.client();
    if (!o || !client) return;
    const body = typeof c.body === "string" ? c.body : c.body.value;
    try {
      const saved = await client.editReviewComment(o.project, o.detail.id, c.id, body);
      c.body = saved.body;
      c.savedBody = saved.body;
      this.setMode(c, vscode.CommentMode.Preview);
    } catch (e) {
      this.showError(e);
    }
  }

  private async deleteComment(c: ForgeComment): Promise<void> {
    const o = this.openedOf(c.thread.uri);
    const client = this.host.client();
    if (!o || !client) return;
    try {
      await client.deleteReviewComment(o.project, o.detail.id, c.id);
      o.commentIds.delete(c.id);
      o.detail.comments = o.detail.comments.filter((x) => x.id !== c.id);
      c.thread.comments = c.thread.comments.filter((x) => (x as ForgeComment).id !== c.id);
      if (!c.thread.comments.length) {
        c.thread.dispose();
        o.threads = o.threads.filter((t) => t !== c.thread);
      }
    } catch (e) {
      this.showError(e);
    }
  }

  // ---- deciding ----------------------------------------------------------------------------

  /** The review a command is about: its argument (a URI, a comment thread), the active editor, or a pick. */
  private async target(arg?: unknown): Promise<{ project: string; rid: string } | undefined> {
    let key: string | undefined;
    if (arg instanceof vscode.Uri) key = this.docs.get(arg.toString());
    else if (arg && typeof arg === "object" && "uri" in arg && (arg as { uri: unknown }).uri instanceof vscode.Uri) key = this.docs.get((arg as { uri: vscode.Uri }).uri.toString());
    const active = vscode.window.activeTextEditor?.document.uri;
    if (!key && active) key = this.docs.get(active.toString());
    const o = key ? this.opened.get(key) : undefined;
    if (o) return { project: o.project, rid: o.detail.id };
    const list = [...this.open.values()];
    if (!list.length) {
      void vscode.window.showInformationMessage("Forge: no open reviews.");
      return undefined;
    }
    const picked = list.length === 1 ? { review: list[0] } : await vscode.window.showQuickPick(list.map((r) => ({ ...reviewItem(r), review: r })), { title: "Forge: which review?" });
    return picked?.review.project ? { project: picked.review.project, rid: picked.review.id } : undefined;
  }

  private async decideCommand(decision: Decision, arg?: unknown): Promise<void> {
    const t = await this.target(arg);
    if (t) await this.decide(t.project, t.rid, decision);
  }

  async decide(project: string, rid: string, decision: Decision): Promise<void> {
    const client = this.host.client();
    if (!client) return;
    let detail: ReviewDetail;
    try {
      detail = await client.review(project, rid);
    } catch (e) {
      return this.showError(e);
    }
    const label = reviewLabel(detail);
    const choice: DecisionChoice | undefined = decisionsOf(detail).find((d) => d.decision === decision);
    if (!choice) {
      const why = detail.status !== "open" ? `it is ${detail.status.replace(/_/g, " ")}` : "this review doesn't offer it";
      return void vscode.window.showWarningMessage(`Forge: cannot do that for review ${label}: ${why}.`);
    }
    let message: string | undefined;
    if (decision === "request_changes") {
      message = await vscode.window.showInputBox({
        title: `Request changes: ${label} · ${detail.title}`,
        prompt: "An optional message (your line comments go with it)",
        placeHolder: "What should change?",
        ignoreFocusOut: true,
      });
      if (message === undefined) return;
    } else {
      const go = await vscode.window.showInformationMessage(`${choice.label}: review ${label} — ${detail.title}?`, { modal: true }, choice.label);
      if (go !== choice.label) return;
    }
    try {
      const result = await client.decideReview(project, rid, decision, message);
      const text = decisionReply(result);
      if (result.converted) void vscode.window.showWarningMessage(`Forge: ${text}`);
      else void vscode.window.showInformationMessage(`Forge: ${text}`);
      this.fromEvent(project, result.review);
    } catch (e) {
      this.showError(e);
    }
  }

  private showError(e: unknown): void {
    if (e instanceof ForgeError) return void vscode.window.showErrorMessage(`Forge: ${decisionError(e)}`);
    void vscode.window.showErrorMessage(`Forge: ${errorText(e)}`);
  }

  /** Context keys for the editor title menu of the active review document. */
  private updateEditorContext(): void {
    const uri = vscode.window.activeTextEditor?.document.uri;
    const o = uri ? this.openedOf(uri) : undefined;
    const ds = o ? decisionsOf(o.detail).map((d) => d.decision) : [];
    const set = (k: string, v: boolean) => void vscode.commands.executeCommand("setContext", k, v);
    set("forge.reviewEditor", !!o && o.detail.status === "open");
    set("forge.review.merges", !!o?.detail.merges);
    set("forge.review.forward", ds.includes("approve_forward"));
    set("forge.review.feedback", ds.includes("request_changes"));
    set("forge.review.giveUp", ds.includes("give_up"));
  }
}
