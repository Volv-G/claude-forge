// The Prime panel's webview script. The extension sends the thread as escaped HTML; this
// script shows it, keeps the scroll position, and reports clicks and the text box.
// @ts-check
(function () {
  // eslint-disable-next-line no-undef
  const vscode = acquireVsCodeApi();
  const $ = (id) => /** @type {HTMLElement} */ (document.getElementById(id));
  const thread = $("thread");
  const text = /** @type {HTMLTextAreaElement} */ ($("text"));
  const filter = /** @type {HTMLInputElement} */ ($("filter"));
  let focusSeq = 0;

  function atBottom() {
    return thread.scrollHeight - thread.scrollTop - thread.clientHeight < 40;
  }

  function reveal(seq) {
    const el = thread.querySelector(`[data-seq="${seq}"]`);
    if (!el) return false;
    el.scrollIntoView({ block: "center" });
    el.classList.add("flash");
    setTimeout(() => el.classList.remove("flash"), 1600);
    return true;
  }

  function render(s) {
    $("title").textContent = s.title;
    $("conn").textContent = s.connection;
    $("conn").className = `conn ${s.connection.startsWith("connected") ? "ok" : "warn"}`;
    $("signin").hidden = s.signedIn;
    $("forge").hidden = !s.hasProject;
    $("busy").hidden = !s.busy;
    filter.checked = s.vscodeOnly;
    text.disabled = !s.hasProject;
    $("send").toggleAttribute("disabled", !s.hasProject);
    const stick = atBottom();
    thread.innerHTML = s.html || `<div class="empty">${s.hasProject ? "No messages yet. Ask Prime about a selection (Ctrl+Alt+Q) or write below." : ""}</div>`;
    if (focusSeq && reveal(focusSeq)) {
      vscode.postMessage({ type: "focused", seq: focusSeq });
      focusSeq = 0;
    } else if (stick) {
      thread.scrollTop = thread.scrollHeight;
    }
  }

  window.addEventListener("message", (ev) => {
    const m = ev.data;
    if (m.type === "state") render(m.state);
    else if (m.type === "focus") {
      if (!reveal(m.seq)) focusSeq = m.seq;
    }
  });

  document.addEventListener("click", (ev) => {
    const a = /** @type {HTMLElement | null} */ (ev.target instanceof Element ? ev.target.closest("a") : null);
    if (!a) return;
    ev.preventDefault();
    if (a.classList.contains("ref")) {
      const end = a.dataset.end ? Number(a.dataset.end) : undefined;
      vscode.postMessage({ type: "open", path: a.dataset.path, line: Number(a.dataset.line), end });
    } else if (a.classList.contains("ext")) {
      vscode.postMessage({ type: "openLink", href: a.dataset.href });
    } else if (a.classList.contains("open-forge")) {
      vscode.postMessage({ type: "openForge", seq: Number(a.dataset.seq) });
    }
  });

  function send() {
    const t = text.value;
    if (!t.trim()) return;
    vscode.postMessage({ type: "send", text: t });
    text.value = "";
  }
  $("send").addEventListener("click", send);
  text.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) {
      ev.preventDefault();
      send();
    }
  });
  filter.addEventListener("change", () => vscode.postMessage({ type: "filter", vscodeOnly: filter.checked }));
  $("signin").addEventListener("click", () => vscode.postMessage({ type: "signIn" }));
  $("choose").addEventListener("click", () => vscode.postMessage({ type: "selectProject" }));
  $("forge").addEventListener("click", () => vscode.postMessage({ type: "openForge" }));
  vscode.postMessage({ type: "ready" });
})();
