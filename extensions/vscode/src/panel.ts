// The Prime panel: a webview view in the "Claude Forge" activity bar container. The extension
// renders the thread to escaped HTML (thread.ts) and posts it; the webview script
// (media/panel.js) only shows it and reports clicks and the follow-up text box.

import * as vscode from "vscode";

export interface PanelState {
  /** "Demo · coder/x", or what is missing ("Sign in to Forge", "Choose a project"). */
  title: string;
  /** "connected", "connecting…", "offline: <reason>". */
  connection: string;
  signedIn: boolean;
  hasProject: boolean;
  busy: boolean;
  vscodeOnly: boolean;
  /** The thread's items as HTML (escaped by the renderer). */
  html: string;
}

/** What the panel asks the extension to do. */
export interface PanelHost {
  ready(): void;
  openRef(path: string, line: number, endLine?: number): void;
  openForge(seq?: number): void;
  openLink(href: string): void;
  send(text: string): void;
  setFilter(vscodeOnly: boolean): void;
  signIn(): void;
  selectProject(): void;
}

type FromWebview =
  | { type: "ready" }
  | { type: "open"; path: string; line: number; end?: number }
  | { type: "openForge"; seq?: number }
  | { type: "openLink"; href: string }
  | { type: "send"; text: string }
  | { type: "filter"; vscodeOnly: boolean }
  | { type: "signIn" }
  | { type: "selectProject" }
  | { type: "focused"; seq: number };

export class PrimePanel implements vscode.WebviewViewProvider {
  static readonly viewId = "forge.chat";
  private view: vscode.WebviewView | undefined;
  private last: PanelState | undefined;
  private pendingFocus: number | undefined;

  constructor(
    private readonly extensionUri: vscode.Uri,
    private readonly host: PanelHost,
  ) {}

  resolveWebviewView(view: vscode.WebviewView): void {
    this.view = view;
    const media = vscode.Uri.joinPath(this.extensionUri, "media");
    view.webview.options = { enableScripts: true, enableCommandUris: false, localResourceRoots: [media] };
    view.webview.html = this.html(view.webview, media);
    view.webview.onDidReceiveMessage((m: FromWebview) => this.receive(m));
    view.onDidDispose(() => (this.view = undefined));
    view.onDidChangeVisibility(() => {
      if (view.visible && this.last) this.post(this.last);
    });
  }

  private receive(m: FromWebview): void {
    switch (m.type) {
      case "ready":
        this.host.ready();
        if (this.last) this.post(this.last);
        if (this.pendingFocus) this.focus(this.pendingFocus);
        return;
      case "open":
        if (typeof m.path === "string" && Number.isInteger(m.line)) this.host.openRef(m.path, m.line, Number.isInteger(m.end) ? m.end : undefined);
        return;
      case "openForge":
        this.host.openForge(Number.isInteger(m.seq) ? m.seq : undefined);
        return;
      case "openLink":
        if (typeof m.href === "string" && /^https?:\/\//i.test(m.href)) this.host.openLink(m.href);
        return;
      case "send":
        if (typeof m.text === "string" && m.text.trim()) this.host.send(m.text);
        return;
      case "filter":
        this.host.setFilter(!!m.vscodeOnly);
        return;
      case "signIn":
        this.host.signIn();
        return;
      case "selectProject":
        this.host.selectProject();
        return;
      case "focused":
        this.focused(m.seq);
        return;
    }
  }

  private post(state: PanelState): void {
    void this.view?.webview.postMessage({ type: "state", state });
  }

  update(state: PanelState): void {
    this.last = state;
    this.post(state);
  }

  /** Reveal the panel and scroll to a message (once it is in the thread). */
  async show(seq?: number): Promise<void> {
    if (seq) this.pendingFocus = seq;
    await vscode.commands.executeCommand(`${PrimePanel.viewId}.focus`);
    if (seq) this.focus(seq);
  }

  private focus(seq: number): void {
    if (!this.view) return;
    void this.view.webview.postMessage({ type: "focus", seq });
  }

  /** The message was shown: forget it. */
  private focused(seq: number): void {
    if (this.pendingFocus === seq) this.pendingFocus = undefined;
  }

  private html(webview: vscode.Webview, media: vscode.Uri): string {
    const nonce = [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");
    const css = webview.asWebviewUri(vscode.Uri.joinPath(media, "panel.css"));
    const js = webview.asWebviewUri(vscode.Uri.joinPath(media, "panel.js"));
    const csp = `default-src 'none'; style-src ${webview.cspSource}; img-src ${webview.cspSource}; script-src 'nonce-${nonce}';`;
    return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8">
<meta http-equiv="Content-Security-Policy" content="${csp}">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<link rel="stylesheet" href="${css}">
<title>Prime</title>
</head>
<body>
<header>
  <div class="title-row">
    <span id="title" class="title">Prime</span>
    <span id="conn" class="conn"></span>
  </div>
  <div class="actions">
    <button id="signin" class="link" hidden>Sign in</button>
    <button id="choose" class="link">Project…</button>
    <button id="forge" class="link" title="Open the project in Forge">Open in Forge</button>
    <label class="filter"><input id="filter" type="checkbox"> VS Code questions only</label>
  </div>
</header>
<main id="thread" aria-live="polite"></main>
<div id="busy" class="busy" hidden>Prime is working…</div>
<footer>
  <textarea id="text" rows="2" placeholder="Follow-up to Prime (Enter sends, Shift+Enter: new line)"></textarea>
  <button id="send">Send</button>
</footer>
<script nonce="${nonce}" src="${js}"></script>
</body>
</html>`;
  }
}
