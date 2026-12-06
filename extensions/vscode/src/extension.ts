// Claude Forge for VS Code: ask the project's Prime about code, and follow the answer in a
// side panel, and review what Forge's pipelines ask a human to review (reviews.ts). See README.md.
// The logic that needs no VS Code lives in the pure modules (api, sse, context, mapping, thread,
// refs, markdown, review); this file wires them to the editor.

import * as vscode from "vscode";
import { ForgeClient, ForgeError, forgeLink, normalizeBaseUrl } from "./api";
import { QuestionLenses } from "./codelens";
import { buildContext, describeRef, forgePath, normalizeRelPath, rangesFromSelections } from "./context";
import { gitInfo, watchBranches } from "./git";
import { choiceLabel, decide, fromMatch, fromProject, kindLabel, pickItems, type Choice } from "./mapping";
import { PrimePanel, type PanelHost } from "./panel";
import { ReviewManager } from "./reviews";
import { SseClient } from "./sse";
import { ThreadStore, buildItems, itemHtml } from "./thread";
import type { ChatEvent, ChatSnapshot, Me, ResolveMatch } from "./types";

const MAX_CODE_BYTES = 61_440;

/** What one workspace folder is mapped to. */
interface FolderState {
  folder: vscode.WorkspaceFolder;
  choice?: Choice;
  /** Candidates when the user has to choose. */
  matches: ResolveMatch[];
  status: "unresolved" | "mapped" | "choose" | "none" | "error";
  error?: string;
}

function config() {
  const c = vscode.workspace.getConfiguration("forge");
  return {
    url: normalizeBaseUrl(c.get<string>("url", "") ?? ""),
    auth: c.get<"token" | "none">("auth", "token"),
    maxCodeBytes: Math.min(MAX_CODE_BYTES, Math.max(0, c.get<number>("maxCodeBytes", 16_384) ?? 16_384)),
  };
}

const tokenKey = (url: string) => `forge.token:${url}`;
const choiceKey = (folder: vscode.WorkspaceFolder) => `forge.choice:${folder.uri.toString()}`;

class Controller implements PanelHost, vscode.Disposable {
  private client: ForgeClient | null = null;
  private me: Me | null = null;
  /** Why there is no usable connection ("" when there is). */
  private problem = "";
  private readonly folders = new Map<string, FolderState>();
  /** The folder whose project the panel shows. */
  private shown: FolderState | undefined;
  private sse: SseClient | null = null;
  private streamKey = "";
  private store = new ThreadStore();
  private connection = "not connected";
  private readonly status: vscode.StatusBarItem;
  readonly panel: PrimePanel;
  readonly lenses: QuestionLenses;
  readonly reviews: ReviewManager;
  private readonly subs: vscode.Disposable[] = [];
  private resolving: Promise<void> | null = null;

  constructor(private readonly ctx: vscode.ExtensionContext) {
    this.panel = new PrimePanel(ctx.extensionUri, this);
    this.lenses = new QuestionLenses({
      entriesFor: (doc) => (this.folderOf(doc.uri) === this.shown ? this.store.entries : []),
      forgePathOf: (doc) => {
        const f = this.folderOf(doc.uri);
        return f?.choice ? forgePath(f.choice.subdir, vscode.workspace.asRelativePath(doc.uri, false)) : undefined;
      },
    });
    this.status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 50);
    this.status.show();
    this.reviews = new ReviewManager(ctx, {
      client: () => this.client,
      username: () => this.me?.user?.username,
      mappedProjects: () => new Set([...this.folders.values()].flatMap((f) => (f.choice ? [f.choice.project] : []))),
    });
  }

  dispose(): void {
    this.sse?.stop();
    this.reviews.dispose();
    this.status.dispose();
    this.subs.forEach((s) => s.dispose());
  }

  private get vscodeOnly(): boolean {
    return this.ctx.workspaceState.get<boolean>("forge.vscodeOnly", false);
  }

  private folderOf(uri: vscode.Uri): FolderState | undefined {
    const f = vscode.workspace.getWorkspaceFolder(uri);
    return f ? this.folders.get(f.uri.toString()) : undefined;
  }

  // ---- connection and mapping -------------------------------------------------------------

  /** Re-read the settings and the token, check the connection, resolve every folder. */
  async refresh(): Promise<void> {
    if (this.resolving) return this.resolving;
    this.resolving = this.doRefresh().finally(() => (this.resolving = null));
    return this.resolving;
  }

  private async doRefresh(): Promise<void> {
    await this.connect();
    this.reviews.connectionChanged();
  }

  private async connect(): Promise<void> {
    const { url, auth } = config();
    this.me = null;
    this.client = null;
    if (!url) {
      this.problem = "Set the Forge URL: run “Forge: Sign in”.";
      this.disconnect();
      return this.render();
    }
    const token = auth === "token" ? await this.ctx.secrets.get(tokenKey(url)) : undefined;
    if (auth === "token" && !token) {
      this.problem = "Sign in with an API token (Forge: Sign in).";
      this.disconnect();
      return this.render();
    }
    const client = new ForgeClient(url, token);
    try {
      const me = await client.me();
      if (me.auth_enabled && !me.authenticated) {
        this.problem = "The API token was not accepted: sign in again.";
        this.disconnect();
        return this.render();
      }
      this.me = me;
      this.client = client;
      this.problem = "";
    } catch (e) {
      this.problem = e instanceof ForgeError ? e.message : String(e);
      this.disconnect();
      return this.render();
    }
    const current = new Set((vscode.workspace.workspaceFolders ?? []).map((f) => f.uri.toString()));
    for (const k of [...this.folders.keys()]) if (!current.has(k)) this.folders.delete(k);
    await Promise.all((vscode.workspace.workspaceFolders ?? []).map((f) => this.resolveFolder(f)));
    this.pickShown();
    this.render();
  }

  private async resolveFolder(folder: vscode.WorkspaceFolder): Promise<FolderState> {
    const state: FolderState = this.folders.get(folder.uri.toString()) ?? { folder, matches: [], status: "unresolved" };
    this.folders.set(folder.uri.toString(), state);
    if (!this.client) return state;
    try {
      const git = await gitInfo(folder.uri);
      const matches = await this.client.resolve({ path: folder.uri.fsPath, remote: git.remote, branch: git.branch });
      const decision = decide(matches, this.ctx.workspaceState.get<Choice>(choiceKey(folder)));
      state.matches = matches;
      state.error = undefined;
      if (decision.kind === "use") {
        state.choice = decision.choice;
        state.status = "mapped";
      } else {
        state.choice = undefined;
        state.status = decision.kind;
      }
    } catch (e) {
      state.status = "error";
      state.error = e instanceof Error ? e.message : String(e);
      if (e instanceof ForgeError && e.status === 401) this.problem = "The API token was not accepted: sign in again.";
    }
    return state;
  }

  /** Show the project of the active editor's folder (else the first mapped folder). */
  pickShown(): void {
    const editor = vscode.window.activeTextEditor;
    const byEditor = editor ? this.folderOf(editor.document.uri) : undefined;
    const next = byEditor ?? (this.shown && this.folders.has(this.shown.folder.uri.toString()) ? this.shown : undefined) ?? [...this.folders.values()].find((f) => f.choice) ?? [...this.folders.values()][0];
    this.show(next);
  }

  private show(state: FolderState | undefined): void {
    this.shown = state;
    const key = state?.choice && this.client ? `${this.client.base}|${state.choice.project}` : "";
    if (key === this.streamKey) return this.render();
    this.disconnect();
    if (!key || !state?.choice || !this.client) return this.render();
    this.streamKey = key;
    const client = this.client;
    const project = state.choice.project;
    this.sse = new SseClient({
      url: client.chatEventsUrl(state.choice.project),
      headers: client.headers(),
      onEvent: (ev) => {
        try {
          if (ev.event === "snapshot") {
            const snap = JSON.parse(ev.data) as ChatSnapshot;
            this.store.snapshot(snap);
            this.reviews.fromSnapshot(project, snap.reviews);
          } else if (ev.event === "event") {
            const e = JSON.parse(ev.data) as ChatEvent;
            if (e.type === "review" && "review" in e) return this.reviews.fromEvent(project, e.review);
            if (!this.store.event(e)) return;
          }
        } catch {
          return;
        }
        this.render();
        this.lenses.refresh();
      },
      onState: (s, detail) => {
        this.connection = s === "open" ? "connected" : s === "connecting" ? "connecting…" : s === "retrying" ? `offline: ${detail ?? ""}, retrying` : "not connected";
        this.render();
      },
      onFatal: (status, message) => {
        this.connection = `offline: ${message}`;
        if (status === 401) this.problem = "The API token was not accepted: sign in again.";
        this.render();
      },
    });
    this.sse.start();
  }

  private disconnect(): void {
    this.sse?.stop();
    this.sse = null;
    this.streamKey = "";
    this.store = new ThreadStore();
    this.connection = "not connected";
    this.lenses.refresh();
  }

  // ---- rendering --------------------------------------------------------------------------

  render(): void {
    const choice = this.shown?.choice;
    let title: string;
    if (this.problem) title = this.problem;
    else if (choice) title = choiceLabel(choice);
    else if (this.shown?.status === "choose") title = "Choose the Forge project for this folder";
    else if (this.shown?.status === "error") title = `Forge: ${this.shown.error}`;
    else title = "No Forge project for this folder";
    const items = choice ? buildItems(this.store.entries, this.vscodeOnly) : [];
    this.panel.update({
      title,
      connection: this.problem ? "" : this.connection,
      signedIn: !!this.client,
      hasProject: !!choice && !!this.client,
      busy: this.store.status.busy,
      vscodeOnly: this.vscodeOnly,
      html: items.map((i) => itemHtml(i, choice?.root)).join("\n"),
    });
    this.renderStatus();
  }

  private renderStatus(): void {
    const choice = this.shown?.choice;
    if (!this.client) {
      this.status.text = "$(account) Forge: sign in";
      this.status.tooltip = this.problem || "Sign in to Claude Forge";
      this.status.command = "forge.signIn";
    } else if (choice) {
      this.status.text = `$(comment-discussion) Forge: ${choiceLabel(choice)}`;
      this.status.tooltip = `${kindLabel(choice)} · ${choice.root}${choice.subdir ? `/${choice.subdir}` : ""}\n${this.connection}\nClick to choose another project or worktree.`;
      this.status.command = "forge.selectProject";
    } else {
      this.status.text = this.shown?.status === "choose" ? "$(question) Forge: choose project" : "$(circle-slash) Forge: no project";
      this.status.tooltip = this.shown?.error ?? "Map this folder to a Forge project";
      this.status.command = "forge.selectProject";
    }
  }

  // ---- commands ---------------------------------------------------------------------------

  async signIn(): Promise<void> {
    const cfg = vscode.workspace.getConfiguration("forge");
    let url = config().url;
    if (!url) {
      const input = await vscode.window.showInputBox({
        title: "Forge: Sign in",
        prompt: "The URL of your Forge (as you open it in the browser)",
        placeHolder: "http://127.0.0.1:<port>",
        ignoreFocusOut: true,
        validateInput: (v) => (normalizeBaseUrl(v) ? undefined : "An http(s) URL"),
      });
      if (!input) return;
      url = normalizeBaseUrl(input)!;
      await cfg.update("url", url, vscode.ConfigurationTarget.Global);
    }
    if (config().auth === "none") {
      await this.refresh();
      if (this.problem) void vscode.window.showErrorMessage(`Forge: ${this.problem}`);
      return;
    }
    const token = await vscode.window.showInputBox({
      title: `Forge: Sign in to ${url}`,
      prompt: "A personal API token: in Forge, open the user menu → API tokens → Create token.",
      placeHolder: "forge_pat_…",
      password: true,
      ignoreFocusOut: true,
      validateInput: (v) => (v.trim() ? undefined : "Paste the token"),
    });
    if (!token) return;
    try {
      const me = await new ForgeClient(url, token.trim()).me();
      if (me.auth_enabled && !me.authenticated) throw new ForgeError(401, "the token was not accepted");
      if (!me.auth_enabled) {
        void vscode.window.showInformationMessage("This Forge has authentication off; the token is not needed (you can set forge.auth to “none”).");
      }
      await this.ctx.secrets.store(tokenKey(url), token.trim());
      await this.refresh();
      if (me.user) void vscode.window.showInformationMessage(`Forge: signed in as ${me.user.username} (${me.user.role}).`);
    } catch (e) {
      void vscode.window.showErrorMessage(`Forge: ${e instanceof Error ? e.message : String(e)}`);
    }
  }

  async signOut(): Promise<void> {
    const url = config().url;
    if (url) await this.ctx.secrets.delete(tokenKey(url));
    await this.refresh();
  }

  /** Choose the project/worktree of a folder (the shown one, or the active editor's). */
  async selectProject(folder?: vscode.WorkspaceFolder): Promise<Choice | undefined> {
    if (!this.client) {
      await this.signIn();
      if (!this.client) return undefined;
    }
    const target = folder ?? this.shown?.folder ?? (await vscode.window.showWorkspaceFolderPick());
    if (!target) return undefined;
    const state = await this.resolveFolder(target);
    type Row = vscode.QuickPickItem & { choice?: Choice; all?: boolean };
    const rows: Row[] = pickItems(state.matches).map((p) => ({ label: p.label, description: p.description, detail: p.detail, choice: fromMatch(p.match) }));
    rows.push({ label: "$(list-unordered) All projects…", description: "pick one by hand (paths are sent relative to this folder)", all: true });
    const picked = await vscode.window.showQuickPick(rows, { title: `Forge project for “${target.name}”`, matchOnDescription: true, ignoreFocusOut: true });
    if (!picked) return undefined;
    let choice = picked.choice;
    if (picked.all) {
      const projects = (await this.client!.projects()).filter((p) => !p.archived_at);
      const p = await vscode.window.showQuickPick(
        projects.map((x) => ({ label: x.name, description: x.id, detail: x.workspace, project: x })),
        { title: "All Forge projects", ignoreFocusOut: true },
      );
      if (!p) return undefined;
      choice = fromProject(p.project);
    }
    if (!choice) return undefined;
    await this.ctx.workspaceState.update(choiceKey(target), choice);
    state.choice = choice;
    state.status = "mapped";
    this.show(state);
    this.render();
    return choice;
  }

  /** The mapped folder of a document, asking the user to sign in or choose when needed. */
  private async ensureMapped(folder: vscode.WorkspaceFolder): Promise<FolderState | undefined> {
    if (!this.client) {
      await this.refresh();
      if (!this.client) {
        const go = await vscode.window.showWarningMessage(`Forge: ${this.problem || "not signed in"}`, "Sign in");
        if (go) await this.signIn();
        if (!this.client) return undefined;
      }
    }
    let state = this.folders.get(folder.uri.toString());
    if (!state || state.status === "unresolved" || state.status === "error") state = await this.resolveFolder(folder);
    if (!state.choice) await this.selectProject(folder);
    return state.choice ? state : undefined;
  }

  async askPrime(uri?: vscode.Uri, wholeFile = false): Promise<void> {
    const editor = vscode.window.activeTextEditor;
    let doc: vscode.TextDocument | undefined;
    let whole = wholeFile;
    if (uri instanceof vscode.Uri && (!editor || editor.document.uri.toString() !== uri.toString())) {
      doc = await vscode.workspace.openTextDocument(uri);
      whole = true;
    } else {
      doc = editor?.document;
    }
    if (!doc) return void vscode.window.showWarningMessage("Forge: open a file to ask Prime about it.");
    if (doc.isUntitled) return void vscode.window.showWarningMessage("Forge: save the file first; Prime needs a path in the workspace.");
    const folder = vscode.workspace.getWorkspaceFolder(doc.uri);
    if (!folder) return void vscode.window.showWarningMessage("Forge: the file is outside the workspace folders.");
    const state = await this.ensureMapped(folder);
    if (!state?.choice || !this.client) return;
    const choice = state.choice;
    const git = await gitInfo(doc.uri);
    const ranges = whole || !editor || editor.document !== doc ? null : rangesFromSelections(editor.selections);
    const d = doc;
    const context = buildContext({
      relPath: normalizeRelPath(vscode.workspace.asRelativePath(doc.uri, false)),
      subdir: choice.subdir,
      ranges,
      lineCount: doc.lineCount,
      getText: (s, e) => d.getText(new vscode.Range(s - 1, 0, e - 1, d.lineAt(e - 1).text.length)),
      maxBytes: config().maxCodeBytes,
      language: doc.languageId,
      branch: git.branch,
      commit: git.commit,
      dirty: git.dirty || doc.isDirty,
      worktree: choice.worktree?.id,
    });
    const question = await vscode.window.showInputBox({
      title: `Ask Prime (${choiceLabel(choice)})`,
      prompt: `Ask Prime about ${describeRef(context)}`,
      placeHolder: "Why does this retry twice?",
      ignoreFocusOut: true,
      validateInput: (v) => (v.trim() ? undefined : "Type a question (longer follow-ups: the Prime panel)"),
    });
    if (!question) return;
    try {
      const r = await this.client.postChat(choice.project, question.trim(), context);
      if (this.shown !== state) this.show(state);
      this.render();
      await this.panel.show(r.seq);
    } catch (e) {
      this.reportError(e, choice);
    }
  }

  private reportError(e: unknown, choice?: Choice): void {
    if (e instanceof ForgeError) {
      if (e.status === 401) {
        this.problem = "The API token was not accepted: sign in again.";
        this.render();
        void vscode.window.showErrorMessage(`Forge: ${this.problem}`, "Sign in").then((go) => go && this.signIn());
        return;
      }
      if (e.status === 403) {
        const role = this.me?.policy?.prime_role ?? "admin";
        void vscode.window.showErrorMessage(`Forge: asking Prime needs the ${role} role (${e.message}).`);
        return;
      }
      if (e.status === 0) {
        void vscode.window.showErrorMessage(`Forge: ${e.message}`);
        return;
      }
      void vscode.window.showErrorMessage(`Forge${choice ? ` (${choice.projectName})` : ""}: ${e.message}`);
      return;
    }
    void vscode.window.showErrorMessage(`Forge: ${e instanceof Error ? e.message : String(e)}`);
  }

  // ---- PanelHost --------------------------------------------------------------------------

  ready(): void {
    this.render();
  }

  async openRef(path: string, line: number, endLine?: number): Promise<void> {
    const state = this.shown;
    if (!state?.choice) return;
    const subdir = state.choice.subdir.replace(/\/+$/, "");
    let rel = path;
    if (subdir) {
      if (!rel.startsWith(`${subdir}/`)) {
        void vscode.window.showWarningMessage(`Forge: ${path} is outside the opened folder (${subdir}).`);
        return;
      }
      rel = rel.slice(subdir.length + 1);
    }
    const uri = vscode.Uri.joinPath(state.folder.uri, ...rel.split("/").filter(Boolean));
    try {
      const doc = await vscode.workspace.openTextDocument(uri);
      const start = Math.min(Math.max(1, line), doc.lineCount) - 1;
      const end = Math.min(Math.max(line, endLine ?? line), doc.lineCount) - 1;
      const range = new vscode.Range(start, 0, end, doc.lineAt(end).text.length);
      await vscode.window.showTextDocument(doc, { selection: range, preview: true, viewColumn: vscode.ViewColumn.One });
    } catch {
      void vscode.window.showWarningMessage(`Forge: cannot open ${rel} in this folder.`);
    }
  }

  async openForge(seq?: number): Promise<void> {
    const choice = this.shown?.choice;
    if (!choice || !this.client) return;
    const target = await vscode.env.asExternalUri(vscode.Uri.parse(forgeLink(this.client.base, choice.project, seq)));
    await vscode.env.openExternal(target);
  }

  openLink(href: string): void {
    void vscode.env.openExternal(vscode.Uri.parse(href));
  }

  async send(text: string): Promise<void> {
    const choice = this.shown?.choice;
    if (!choice || !this.client) return;
    try {
      await this.client.postChat(choice.project, text.trim());
    } catch (e) {
      this.reportError(e, choice);
    }
  }

  async setFilter(vscodeOnly: boolean): Promise<void> {
    await this.ctx.workspaceState.update("forge.vscodeOnly", vscodeOnly);
    this.render();
  }
}

export function activate(ctx: vscode.ExtensionContext): void {
  const c = new Controller(ctx);
  const cmd = (id: string, fn: (...args: never[]) => unknown) => ctx.subscriptions.push(vscode.commands.registerCommand(id, fn));
  ctx.subscriptions.push(
    c,
    vscode.window.registerWebviewViewProvider(PrimePanel.viewId, c.panel, { webviewOptions: { retainContextWhenHidden: true } }),
    vscode.languages.registerCodeLensProvider({ pattern: "**/*" }, c.lenses),
  );
  cmd("forge.askPrime", (uri?: vscode.Uri) => c.askPrime(uri));
  cmd("forge.askPrimeFile", (uri?: vscode.Uri) => c.askPrime(uri ?? vscode.window.activeTextEditor?.document.uri, true));
  cmd("forge.signIn", () => c.signIn());
  cmd("forge.signOut", () => c.signOut());
  cmd("forge.selectProject", () => c.selectProject());
  cmd("forge.openInForge", () => c.openForge());
  cmd("forge.showPanel", () => c.panel.show());
  cmd("forge.showQuestion", (seq?: number) => c.panel.show(typeof seq === "number" ? seq : undefined));
  c.reviews.register();

  ctx.subscriptions.push(
    vscode.window.onDidChangeActiveTextEditor(() => c.pickShown()),
    vscode.workspace.onDidChangeWorkspaceFolders(() => void c.refresh()),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration("forge.url") || e.affectsConfiguration("forge.auth")) void c.refresh();
      if (e.affectsConfiguration("forge.codeLens")) c.lenses.refresh();
    }),
    ctx.secrets.onDidChange((e) => {
      if (e.key.startsWith("forge.token:")) void c.refresh();
    }),
  );
  let timer: ReturnType<typeof setTimeout> | undefined;
  void watchBranches(() => {
    // A branch switch can change the matching worktree: resolve again (debounced).
    if (timer) clearTimeout(timer);
    timer = setTimeout(() => void c.refresh(), 1000);
  }).then((d) => ctx.subscriptions.push(d));
  void c.refresh();
}

export function deactivate(): void {}
